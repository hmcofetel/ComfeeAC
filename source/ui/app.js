"use strict";
const invoke = window.__TAURI__.core.invoke;
const $ = id => document.getElementById(id);
const MIN = 16, MAX = 30, COOL = 2;
const MODE = { 1: "Auto", 2: "Cooling", 3: "Drying", 5: "Fan only" };
const num = (v, d) => v.toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d });
const wait = ms => new Promise(r => setTimeout(r, ms));

let real = null;      // last state read from the unit
let pending = {};     // changes not sent yet
let sending = {};     // changes on their way
let busy = false, timer = 0, toastTimer = 0;

function show(page) {
  for (const id of ["login", "control", "usage"]) $(id).hidden = id !== page;
  scrollTo(0, 0);
}
function link(text, cls) { $("link").textContent = text; $("link").className = cls; }
function toast(text) {
  $("toast").textContent = text;
  $("toast").hidden = !text;
  clearTimeout(toastTimer);
  if (text) toastTimer = setTimeout(() => { $("toast").hidden = true; }, 7000);
}

// ---------- dial: 270° arc, open at the bottom ----------
const CX = 150, CY = 145, R = 118;
const point = (deg, r = R) => [CX + r * Math.cos(deg * Math.PI / 180), CY + r * Math.sin(deg * Math.PI / 180)];
const angle = t => 135 + 270 * (t - MIN) / (MAX - MIN);
function arc(from, to) {
  const [x1, y1] = point(from), [x2, y2] = point(to);
  return `M${x1} ${y1}A${R} ${R} 0 ${to - from > 180 ? 1 : 0} 1 ${x2} ${y2}`;
}
$("track").setAttribute("d", arc(135, 405));
for (let t = MIN; t <= MAX; t += 2) {
  const l = document.createElementNS("http://www.w3.org/2000/svg", "line");
  const [x1, y1] = point(angle(t), 98), [x2, y2] = point(angle(t), 103);
  for (const [k, v] of Object.entries({ x1, y1, x2, y2 })) l.setAttribute(k, v);
  $("ticks").append(l);
}

// ---------- control ----------
const now = () => ({ ...real, ...sending, ...pending });
function render() {
  if (!real) return;
  const s = now();
  $("control").classList.toggle("off", !s.power);
  $("target").textContent = `${s.target}°`;
  $("mode-name").textContent = s.power ? MODE[s.mode] ?? "On" : "Off";
  $("room").textContent = s.room == null ? "" : `Room ${s.room}°C`;
  $("fill").setAttribute("d", arc(135, Math.max(angle(s.target), 135.01)));
  const [x, y] = point(angle(s.target));
  $("thumb").setAttribute("cx", x); $("thumb").setAttribute("cy", y);
  $("dial").setAttribute("aria-valuenow", s.target);
  $("dial").setAttribute("aria-valuetext", `${s.target} degrees`);
  $("power").setAttribute("aria-pressed", s.power);
  for (const [box, key] of [["modes", "mode"], ["fans", "fan"]])
    for (const b of $(box).children) b.setAttribute("aria-pressed", +b.dataset.v === s[key]);
  $("eco").hidden = s.ieco == null;
  $("eco").setAttribute("aria-pressed", !!s.ieco);
  $("eco-note").textContent = s.ieco ? "On" : "Saves energy";
  $("boost").setAttribute("aria-pressed", !!s.turbo);
  $("boost-note").textContent = s.turbo ? "On" : "Cools fastest";
  $("watts").textContent = s.watts == null ? "--" : `${num(s.watts, 0)} W`;
  $("run").textContent = s.run == null ? "--" : `${num(s.run, 2)} kWh`;
  $("total").textContent = s.total == null ? "--" : `${num(s.total, 1)} kWh`;
}
/** Runs one request at a time; anything changed meanwhile is sent right after. */
async function run(label, call) {
  busy = true;
  link(label, "busy");
  try {
    real = await call();
    link("Connected", "ok");
    return true;
  } catch (e) {
    pending = {};
    link(real ? "Not responding" : "Offline", "bad");
    toast(String(e));
    return false;
  } finally {
    busy = false; sending = {};
    render();
    if (Object.keys(pending).length) flush();
  }
}
const read = label => run(label, () => invoke("read"));
function set(change) {
  if (!real) { if (!busy) read("Connecting…"); return; }
  Object.assign(pending, change);
  render();
  clearTimeout(timer);
  timer = setTimeout(flush, 500); // several quick taps become one command
}
async function flush() {
  clearTimeout(timer);
  if (busy || !Object.keys(pending).length) return;
  const sent = sending = pending;
  pending = {};
  const ok = await run("Sending…", () => invoke("change", { change: sent }));
  for (const [key, name] of [["ieco", "ECO"], ["turbo", "Boost"]])
    if (ok && sent[key] != null && !(key in pending) && real[key] !== sent[key])
      toast(`The air conditioner did not turn ${name} ${sent[key] ? "on" : "off"}.`);
}
const setTarget = t => { t = Math.max(MIN, Math.min(MAX, t)); if (real && t !== now().target) set({ target: t }); };

$("power").onclick = () => set({ power: !now().power });
$("down").onclick = () => setTarget(Math.ceil(now().target) - 1);
$("up").onclick = () => setTarget(Math.floor(now().target) + 1);
$("modes").onclick = e => {
  const b = e.target.closest("button");
  if (!b) return;
  const mode = +b.dataset.v;
  // ECO and Boost only work while cooling, so leaving that mode turns them off
  const s = now(), c = { mode };
  if (mode !== COOL && s.ieco) c.ieco = false;
  if (mode !== COOL && s.turbo) c.turbo = false;
  set(c);
};
$("fans").onclick = e => {
  const b = e.target.closest("button");
  // Boost runs the fan itself, so picking a speed ends it
  if (b) set(now().turbo ? { fan: +b.dataset.v, turbo: false } : { fan: +b.dataset.v });
};
/** ECO and Boost work against each other, so turning one on turns the other off. */
function extra(key, other, name) {
  const s = now(), on = !s[key];
  if (on && !s.power) return toast(`Turn the air conditioner on before using ${name}.`);
  if (!on) return set({ [key]: false });
  set({ [key]: true, mode: COOL, ...(s[other] ? { [other]: false } : {}) });
}
$("eco").onclick = () => extra("ieco", "turbo", "ECO");
$("boost").onclick = () => extra("turbo", "ieco", "Boost");
function drag(e) {
  const box = $("dial").getBoundingClientRect(), k = 300 / box.width;
  const x = (e.clientX - box.left) * k - CX, y = (e.clientY - box.top) * k - CY;
  if (e.type === "pointerdown" && Math.abs(Math.hypot(x, y) - R) > 26) return false;
  let a = (Math.atan2(y, x) * 180 / Math.PI + 360 - 135) % 360;
  if (a > 270) a = a > 315 ? 0 : 270;
  setTarget(Math.round(MIN + a / 270 * (MAX - MIN)));
  return true;
}
$("dial").onpointerdown = e => { if (drag(e)) $("dial").setPointerCapture(e.pointerId); };
$("dial").onpointermove = e => { if ($("dial").hasPointerCapture(e.pointerId)) drag(e); };
$("dial").onkeydown = e => {
  const d = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[e.key];
  if (d) { e.preventDefault(); setTarget(Math.round(now().target) + d); }
};
$("link").onclick = () => { if (!busy && $("login").hidden) read("Connecting…"); };

// ---------- sign in ----------
$("form").onsubmit = async e => {
  e.preventDefault();
  const b = $("signin"), text = b.firstElementChild;
  if (b.disabled) return;
  const password = $("password").value;
  $("password").value = "";
  toast("");
  b.disabled = true; b.className = "primary wait"; text.textContent = "Connecting…";
  link("Getting the key from Midea…", "busy");
  try {
    await invoke("pair", { email: $("email").value, password });
    b.className = "primary done"; text.textContent = "✓ Connected";
    await wait(800);
    show("control");
    read("Connecting…");
  } catch (err) {
    b.className = "primary shake";
    toast(String(err));
    link("Not connected", "bad");
    $("password").focus();
  }
  b.disabled = false; text.textContent = "Connect";
};

// ---------- energy ----------
let usage = null, table = "days";
const day = (iso, o = { day: "numeric", month: "short" }) => new Date(iso + "T00:00").toLocaleDateString("en-GB", o);
const dong = v => v == null ? "--" : `₫${num(v, 0)}`;
async function loadUsage() {
  try { usage = await invoke("usage"); } catch (e) { return toast(String(e)); }
  $("u-today").textContent = `${num(usage.today, 2)} kWh`;
  $("u-month").textContent = `${num(usage.month, 2)} kWh`;
  $("u-today-cost").textContent = usage.today_cost == null ? "" : `about ${dong(usage.today_cost)}`;
  $("u-month-cost").textContent = usage.month_cost == null ? "" : `about ${dong(usage.month_cost)}`;
  $("note").textContent = (usage.since ? `Recorded since ${day(usage.since.slice(0, 10), { day: "numeric", month: "short", year: "numeric" })}. ` : "")
    + (usage.month_cost == null ? "Enter a price to see costs." : "Costs are estimates for calendar months, at the prices above.");
  bars(); rows(); prices();
}
function bars() {
  const byDay = Object.fromEntries(usage.days.filter(d => !d.to).map(d => [d.from, d.kwh]));
  const costs = Object.fromEntries(usage.days.filter(d => !d.to).map(d => [d.from, d.cost]));
  const end = new Date(usage.date + "T12:00"), days = [];
  for (let i = 13; i >= 0; i--) {
    const d = new Date(end); d.setDate(d.getDate() - i);
    days.push(`${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`);
  }
  const top = Math.max(...days.map(d => byDay[d] ?? 0)), max = top || 1;
  $("bars").replaceChildren(...days.map((d, i) => {
    const v = byDay[d], bar = document.createElement("div");
    bar.className = "bar"; bar.tabIndex = 0;
    const text = `${day(d)}: ${v == null ? "no record" : `${num(v, 2)} kWh${costs[d] == null ? "" : `, ${dong(costs[d])}`}`}`;
    bar.setAttribute("aria-label", text);
    if (v != null) {
      const fill = document.createElement("i");
      fill.style.height = `${Math.max(v / max * 100, 1.5)}%`;
      bar.append(fill);
      if (v === top || i === 13) { // label only the peak and today
        const b = document.createElement("b");
        b.textContent = num(v, v < 10 ? 2 : 1);
        b.style.bottom = `calc((100% - 20px) * ${v / max} + 2px)`;
        bar.append(b);
      }
    }
    if ((13 - i) % 4 === 0) { const l = document.createElement("em"); l.textContent = i === 13 ? "Today" : day(d); bar.append(l); }
    bar.onpointerenter = bar.onfocus = () => { $("tip").textContent = text; $("tip").hidden = false; };
    bar.onpointerleave = bar.onblur = () => { $("tip").hidden = true; };
    return bar;
  }));
}
function rows() {
  $("t-days").setAttribute("aria-pressed", table === "days");
  $("t-months").setAttribute("aria-pressed", table === "months");
  $("th-when").textContent = table === "days" ? "Day" : "Month";
  const list = table === "days"
    ? usage.days.map(d => [d.to ? `${day(d.from)} to ${day(d.to)}` : day(d.from, { weekday: "short", day: "numeric", month: "short" }), d.to && "PC was off, days combined", d.kwh, d.cost])
    : usage.months.map(m => [day(m.month + "-01", { month: "long", year: "numeric" }), m.estimated && "partly estimated", m.kwh, m.cost]);
  $("rows").replaceChildren(...(list.length ? list : [["Nothing recorded yet", "", null]]).map(([name, note, kwh, c]) => {
    const tr = document.createElement("tr");
    for (const t of [name, kwh == null ? "" : num(kwh, 2), kwh == null ? "" : dong(c)]) tr.insertCell().textContent = t;
    if (note) { const s = document.createElement("small"); s.textContent = note; tr.cells[0].append(s); }
    return tr;
  }));
}
$("open-usage").onclick = () => { show("usage"); loadUsage(); };
$("back").onclick = () => show("control");
$("t-days").onclick = () => { table = "days"; if (usage) rows(); };
$("t-months").onclick = () => { table = "months"; if (usage) rows(); };
// ---------- electricity price ----------
let editing = false; // keeps a refresh from wiping what is being typed
function prices(force) {
  const t = usage.tariff;
  $("p-tiered").setAttribute("aria-pressed", t.tiered);
  $("p-flat").setAttribute("aria-pressed", !t.tiered);
  $("tiered-form").hidden = !t.tiered;
  $("flat-form").hidden = t.tiered;
  if (editing && !force) return;
  editing = false;
  $("price").value = t.price ? num(t.price, 0) : "";
  $("other").value = t.other || "";
  $("vat").value = t.vat;
  $("tiers").replaceChildren(...usage.tiers.map((r, i) => {
    const tr = document.createElement("tr"), input = document.createElement("input");
    tr.className = r.kwh > 0 ? "used" : "";
    tr.insertCell().textContent = r.to ? `${r.from}–${r.to}` : `${r.from}+`;
    input.value = num(r.price, 0); input.inputMode = "numeric";
    input.setAttribute("aria-label", `Tier ${i + 1} price`);
    tr.insertCell().append(input);
    tr.insertCell().textContent = r.kwh > 0 ? num(r.kwh, 2) : "";
    tr.insertCell().textContent = r.kwh > 0 ? dong(r.cost) : "";
    return tr;
  }));
  const home = t.other + usage.month;
  $("tier-note").textContent = t.other
    ? `Home this month: about ${num(home, 0)} kWh. Tier costs are before VAT.`
    : "Enter what the rest of your home uses. Without it the unit is charged from the cheapest tier, so costs look too low.";
}
const whole = text => { // 3000, 3,000 or 3.000
  text = text.trim();
  return /^(\d+|\d{1,3}([.,]\d{3})+)$/.test(text) ? Number(text.replace(/[.,]/g, "")) : NaN;
};
const decimal = text => /^\d+([.,]\d+)?$/.test(text.trim()) ? Number(text.trim().replace(",", ".")) : NaN;
async function saveTariff(change) {
  if (!usage) return;
  try {
    await invoke("set_tariff", { tariff: { ...usage.tariff, ...change } });
    toast(""); editing = false;
    await loadUsage();
  } catch (e) { toast(String(e)); }
}
for (const id of ["tiered-form", "flat-form"]) $(id).oninput = () => { editing = true; };
$("p-tiered").onclick = () => saveTariff({ tiered: true });
$("p-flat").onclick = () => saveTariff({ tiered: false });
$("tiered-form").onsubmit = e => {
  e.preventDefault();
  const other = $("other").value.trim() ? decimal($("other").value) : 0, vat = decimal($("vat").value);
  const list = [...$("tiers").querySelectorAll("input")].map(i => whole(i.value));
  if (Number.isNaN(other)) return toast("Enter the rest of your home's use as a number, for example 180.");
  if (Number.isNaN(vat)) return toast("Enter VAT as a number, for example 8.");
  if (list.some(Number.isNaN)) return toast("Enter each tier price as a whole number of dong, for example 1901.");
  saveTariff({ other, vat, prices: list });
};
$("evn").onclick = () => saveTariff({ prices: usage.tiers.map(r => r.default_price) });
$("flat-form").onsubmit = e => {
  e.preventDefault();
  const text = $("price").value, price = text.trim() ? whole(text) : null;
  if (Number.isNaN(price)) return toast("Enter a whole number of dong, for example 3000.");
  saveTariff({ price });
};

// ---------- start ----------
(async () => {
  if (await invoke("paired")) { show("control"); read("Connecting…"); }
  else { show("login"); link("Not connected", ""); $("email").focus(); }
  setInterval(async () => {
    if ($("login").hidden && !busy && !Object.keys(pending).length) {
      await read(real ? "Updating…" : "Connecting…");
      if (!$("usage").hidden) loadUsage();
    }
  }, 30000);
})();
