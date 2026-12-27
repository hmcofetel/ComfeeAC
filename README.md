<img src="source/icons/logo.svg" width="96" alt="">

# Comfee AC

A small Windows app that controls a Comfee (Midea) air conditioner directly over the home network. Written in Rust with Tauri.

- Power, temperature, mode, fan speed, ECO and Boost
- Live power draw, daily and monthly energy use, estimated cost
- Vietnamese tiered electricity prices (EVN, 5 tiers from 1 Nov 2026), or one flat price
- Light and dark theme

## Install

1. Download `ComfeeAC.exe` from [Releases](https://github.com/hmcofetel/ComfeeAC/releases) and put it in a folder of its own.
2. Add the air conditioner to the **SmartHome** (Midea) phone app, using an account with an email and password.
3. Open the app and sign in once. The password is sent only to Midea to get the unit's access key and is never saved.

## Compatibility

Tested on one Comfee unit with the Midea V3 protocol. Other V3 units may work. The app manages one unit, has no heating mode, and its kWh scale was checked on that unit only.

## Files next to the app

| File | Contents |
|---|---|
| `config.json` | Access key for the unit. **Do not share it.** |
| `energy.json` | Energy history and price |
| `recorder.log` | Result of the last background reading |

## Record energy in the background

`ComfeeAC.exe --record` takes one reading and exits. To run it every 5 minutes, run this in PowerShell from the app's folder:

```powershell
$a = New-ScheduledTaskAction -Execute "$PWD\ComfeeAC.exe" -Argument '--record' -WorkingDirectory "$PWD"
$t = New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 5)
Register-ScheduledTask -TaskName 'ComfeeAC-EnergyLog' -Action $a -Trigger $t
```

## Build

```
cd source
cargo test --release
cargo build --release
```

Pushing a tag such as `v1.0.0` builds the app and publishes a release.

## Credits

The network protocol is ported from [msmart-ng](https://github.com/mill1000/midea-msmart), MIT License; see `THIRD-PARTY.md`. This project is not affiliated with Comfee or Midea.
