//! Logs the energy counter and works out usage per day and month (same energy.json format as the Python version).
//! The unit only reports a running total, so usage is the difference between two readings. A break in
//! logging that crosses midnight cannot be assigned to a day and is kept separately in `gaps`.
use crate::tariff::{Tariff, TierUse};
use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeDelta};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, io, path::{Path, PathBuf}};

mod iso {
    use super::*;
    use serde::{Deserializer, Serializer};
    const F: &str = "%Y-%m-%dT%H:%M:%S";
    pub fn serialize<S: Serializer>(t: &NaiveDateTime, s: S) -> Result<S::Ok, S::Error> { s.collect_str(&t.format(F)) }
    pub fn deserialize<'d, D: Deserializer<'d>>(d: D) -> Result<NaiveDateTime, D::Error> {
        NaiveDateTime::parse_from_str(&String::deserialize(d)?, F).map_err(serde::de::Error::custom)
    }
}
#[derive(Serialize, Deserialize, Clone)]
struct Last { #[serde(with = "iso")] time: NaiveDateTime, total: f64 }
#[derive(Serialize, Deserialize, Clone)]
struct Gap { #[serde(with = "iso")] from: NaiveDateTime, #[serde(with = "iso")] to: NaiveDateTime, kwh: f64 }
#[derive(Serialize, Deserialize, Default)]
struct Data {
    price: Option<u32>, last: Option<Last>,
    #[serde(default)] days: BTreeMap<NaiveDate, f64>, #[serde(default)] gaps: Vec<Gap>,
    #[serde(default)] since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] tariff: Option<Tariff>,
}
impl Data {
    /// `price` alone comes from versions before the tiered tariff.
    fn tariff(&self) -> Tariff { self.tariff.clone().unwrap_or_else(|| Tariff::new(self.price)) }
}
#[derive(Serialize)]
pub struct Row { from: String, to: Option<String>, kwh: f64, cost: Option<f64> }
#[derive(Serialize)]
pub struct Month { month: String, kwh: f64, cost: Option<f64>, estimated: bool }
#[derive(Serialize)]
pub struct Summary {
    since: Option<String>, date: String, today: f64, today_cost: Option<f64>, month: f64, month_cost: Option<f64>,
    days: Vec<Row>, months: Vec<Month>, tariff: Tariff, tiers: Vec<TierUse>,
}

pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}
fn r2(v: f64) -> f64 { (v * 100.0).round() / 100.0 }

pub struct Log(pub PathBuf);
impl Log {
    /// The app and the background recorder share the file, so lock across processes.
    fn locked<T>(&self, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let lock = File::options().create(true).truncate(false).write(true).open(self.0.with_extension("lock"))?;
        lock.lock()?;
        f() // the lock is released when the file closes
    }
    fn load(&self) -> io::Result<Data> {
        match std::fs::read_to_string(&self.0) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Data::default()),
            Err(e) => Err(e),
            Ok(t) => serde_json::from_str(&t).or_else(|_| {
                // damaged file: keep a copy instead of overwriting it
                let name = format!("energy-corrupt-{}.json", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                std::fs::rename(&self.0, self.0.with_file_name(name))?;
                Ok(Data::default())
            }),
        }
    }
    fn save(&self, d: &Data) -> io::Result<()> { write_atomic(&self.0, &serde_json::to_string_pretty(d)?) }

    pub fn record(&self, total: f64, now: NaiveDateTime) -> io::Result<()> {
        self.locked(|| {
            let mut d = self.load()?;
            if let Some(last) = &d.last {
                let used = r2(total - last.total);
                if used > 0.0 { // negative: the counter was reset, so only take the new baseline
                    if last.time.date() == now.date() || now - last.time <= TimeDelta::minutes(10) {
                        let day = d.days.entry(now.date()).or_default();
                        *day = r2(*day + used);
                    } else {
                        d.gaps.push(Gap { from: last.time, to: now, kwh: used });
                    }
                }
            } else {
                d.since = Some(now.format("%Y-%m-%dT%H:%M:%S").to_string());
            }
            d.last = Some(Last { time: now, total });
            self.save(&d)
        })
    }
    pub fn set_tariff(&self, t: Tariff) -> io::Result<()> {
        self.locked(|| { let mut d = self.load()?; d.price = t.price; d.tariff = Some(t); self.save(&d) })
    }
    pub fn summary(&self, today: NaiveDate) -> io::Result<Summary> {
        let d = self.locked(|| self.load())?;
        let key = |t: NaiveDate| t.format("%Y-%m").to_string();
        let mut months: BTreeMap<String, (f64, bool)> = BTreeMap::new();
        for (day, k) in &d.days { months.entry(key(*day)).or_default().0 += k; }
        for g in &d.gaps {
            // split a gap between months by time
            let whole = (g.to - g.from).num_seconds().max(1) as f64;
            let split = key(g.from.date()) != key(g.to.date());
            let mut t = g.from;
            while t < g.to {
                let (y, m) = if t.month() == 12 { (t.year() + 1, 1) } else { (t.year(), t.month() + 1) };
                let next = NaiveDate::from_ymd_opt(y, m, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().min(g.to);
                let e = months.entry(key(t.date())).or_default();
                e.0 += g.kwh * (next - t).num_seconds() as f64 / whole;
                e.1 |= split;
                t = next;
            }
        }
        let tariff = d.tariff();
        let month_kwh = |t: NaiveDate| months.get(&key(t)).map_or(0.0, |m| m.0);
        let cost = |t: NaiveDate, kwh: f64| tariff.part_cost(kwh, month_kwh(t));
        let mut rows: Vec<(NaiveDate, bool, Row)> = d.days.iter()
            .map(|(day, k)| (*day, true, Row { from: day.to_string(), to: None, kwh: *k, cost: cost(*day, *k) }))
            .chain(d.gaps.iter().map(|g| (g.to.date(), false,
                Row { from: g.from.date().to_string(), to: Some(g.to.date().to_string()), kwh: g.kwh, cost: cost(g.to.date(), g.kwh) }))).collect();
        rows.sort_by_key(|r| std::cmp::Reverse((r.0, r.1)));
        let (used, month) = (d.days.get(&today).copied().unwrap_or(0.0), month_kwh(today));
        Ok(Summary {
            since: d.since, date: today.to_string(), today: used, today_cost: cost(today, used),
            month, month_cost: tariff.month_cost(month), tiers: tariff.tiers(month),
            days: rows.into_iter().map(|r| r.2).collect(),
            months: months.into_iter().rev().map(|(month, (kwh, estimated))| Month { month, kwh, cost: tariff.month_cost(kwh), estimated }).collect(),
            tariff,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(m: u32, d: u32, h: u32, min: u32) -> NaiveDateTime { NaiveDate::from_ymd_opt(2026, m, d).unwrap().and_hms_opt(h, min, 0).unwrap() }
    fn log(name: &str) -> Log {
        let dir = std::env::temp_dir().join(format!("comfee-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Log(dir.join("energy.json"))
    }
    #[test]
    fn days_months_and_gaps() {
        let l = log("days");
        for (t, w) in [(100.0, at(11, 28, 10, 0)), (100.5, at(11, 28, 12, 0)), (100.5, at(11, 28, 23, 55)), (100.7, at(11, 29, 0, 2)),
            (104.7, at(12, 2, 0, 0)), (105.7, at(12, 2, 9, 0)), (3.0, at(12, 2, 10, 0)), (3.4, at(12, 2, 11, 0))] { l.record(t, w).unwrap(); }
        l.set_tariff(Tariff::new(Some(3000))).unwrap();
        let s = l.summary(at(12, 2, 0, 0).date()).unwrap();
        assert_eq!((s.today, s.tariff.price), (1.4, Some(3000)));
        assert!((s.today_cost.unwrap() - 4200.0).abs() < 1e-6);
        assert_eq!(s.days.iter().map(|r| r.kwh).collect::<Vec<_>>(), [1.4, 4.0, 0.2, 0.5]);
        // same result as the Python version
        assert!((s.months[0].kwh - 2.733950903195924).abs() < 1e-9 && s.months[0].estimated);
        assert!((s.months[1].kwh - 3.366049096804076).abs() < 1e-9);
    }
    #[test]
    fn reads_python_file_and_keeps_broken_one() {
        let l = log("compat");
        std::fs::write(&l.0, r#"{"price": null, "last": {"time": "2026-12-27T21:26:09", "total": 466.42}, "days": {"2026-12-27": 0.08}, "gaps": [], "since": "2026-12-27T21:15:19"}"#).unwrap();
        l.record(466.5, at(12, 27, 21, 40)).unwrap();
        assert_eq!(l.summary(at(12, 27, 0, 0).date()).unwrap().today, 0.16);
        std::fs::write(&l.0, "{oops").unwrap();
        l.record(5.0, at(12, 28, 1, 0)).unwrap();
        assert!(std::fs::read_dir(l.0.parent().unwrap()).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().starts_with("energy-corrupt-")));
    }
    #[test]
    fn many_writers() {
        let l = log("many");
        l.record(0.0, at(12, 1, 0, 0)).unwrap();
        std::thread::scope(|s| for _ in 0..4 { s.spawn(|| for _ in 0..40 {
            l.locked(|| { let mut d = l.load()?; *d.days.entry(at(12, 1, 0, 0).date()).or_default() += 1.0; l.save(&d) }).unwrap();
        }); });
        assert_eq!(l.summary(at(12, 1, 0, 0).date()).unwrap().today, 160.0);
    }
}
