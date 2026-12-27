#![windows_subsystem = "windows"]
mod cloud;
mod device;
mod energy;
mod proto;

use device::{Change, Device, Reading};
use serde::Serialize;
use std::{path::PathBuf, sync::Mutex};
use tauri::State as Shared;

type Res<T> = Result<T, String>;

/// Data lives next to the .exe (COMFEE_DATA points tests at another folder).
fn data(name: &str) -> PathBuf {
    std::env::var_os("COMFEE_DATA").map(PathBuf::from)
        .or_else(|| Some(std::env::current_exe().ok()?.parent()?.to_path_buf()))
        .unwrap_or_default().join(name)
}
fn log() -> energy::Log { energy::Log(data("energy.json")) }

#[derive(Default)]
struct App(Mutex<Option<Device>>);

#[derive(Serialize)]
struct View { power: bool, target: f64, mode: u8, fan: u8, room: Option<f64>, ieco: Option<bool>, turbo: bool, watts: Option<f64>, run: Option<f64>, total: Option<f64> }

fn view(r: Reading) -> View {
    if let Some(e) = r.energy {
        log().record(e.total, chrono::Local::now().naive_local()).ok(); // a failed write must not block control
    }
    let (s, e) = (r.state, r.energy);
    View { power: s.power, target: s.target, mode: s.mode, fan: s.fan, room: s.room, ieco: r.ieco, turbo: s.turbo,
        watts: e.map(|e| e.watts), run: e.map(|e| e.run), total: e.map(|e| e.total) }
}
impl App {
    /// Uses the open connection; if it has failed, reconnects exactly once.
    fn with(&self, f: impl Fn(&mut Device) -> Res<Reading>) -> Res<View> {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = slot.as_mut() {
            if let Ok(r) = f(d) { return Ok(view(r)); }
            *slot = None;
        }
        let mut d = device::connect(&data("config.json"))?;
        let r = f(&mut d)?;
        *slot = Some(d);
        Ok(view(r))
    }
}

#[tauri::command]
fn paired() -> bool { data("config.json").exists() }
#[tauri::command(async)]
fn pair(app: Shared<App>, email: String, password: String) -> Res<()> {
    let d = cloud::pair(email.trim(), &password, &data("config.json"))?;
    *app.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(d);
    Ok(())
}
#[tauri::command(async)]
fn read(app: Shared<App>) -> Res<View> { app.with(|d| d.read()) }
#[tauri::command(async)]
fn change(app: Shared<App>, change: Change) -> Res<View> { app.with(|d| d.change(&change)) }
#[tauri::command(async)]
fn usage() -> Res<energy::Summary> {
    log().summary(chrono::Local::now().date_naive()).map_err(|e| format!("Could not read energy.json: {e}"))
}
#[tauri::command(async)]
fn set_price(price: Option<u32>) -> Res<()> {
    if price.is_some_and(|p| p == 0 || p > 100_000) { return Err("The price must be between 1 and 100,000 ₫.".into()); }
    log().set_price(price).map_err(|e| format!("Could not save the price: {e}"))
}

/// `--record`: one energy reading, then exit, for Task Scheduler. Never changes the unit's state.
fn record_once() {
    let result = match App::default().with(|d| d.read()) {
        Ok(v) if v.total.is_some() => "OK".into(),
        Ok(_) => "The air conditioner reported no energy data".into(),
        Err(e) => format!("Error: {e}"),
    };
    let line = format!("{} {result}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    std::fs::write(data("recorder.log"), line).ok();
}

fn main() {
    if std::env::args().any(|a| a == "--record") { return record_once(); }
    tauri::Builder::default()
        .manage(App::default())
        .invoke_handler(tauri::generate_handler![paired, pair, read, change, usage, set_price])
        .run(tauri::generate_context!())
        .expect("could not open the app window");
}
