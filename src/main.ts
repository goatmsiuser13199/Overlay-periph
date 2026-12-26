import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./styles.css";

type Device = {
  id: string;
  name: string;
  kind: string;
  percent: number | null;
  charging: boolean;
  full: boolean;
  detail: string | null;
  stale: boolean;
};

type Settings = { placement: "taskbar" | "start"; batteryIcon: boolean; launchAtStartup: boolean };
type Theme = { dark: boolean; accent: string };

const app = document.querySelector<HTMLDivElement>("#app")!;
let devices: Device[] = [];
let settings: Settings = { placement: "taskbar", batteryIcon: true, launchAtStartup: true };
let hideTimer = 0;
let drawn = "";
let taskbarLeft = false;

function levelClass(percent: number | null): string {
  if (percent == null) return "";
  if (percent <= 20) return "low";
  if (percent <= 40) return "mid";
  return "";
}

function label(device: Device): string {
  if (device.full) return "Chargé";
  if (device.charging) {
    return device.percent == null ? "En charge" : `En charge, ${device.percent}%`;
  }
  if (device.percent == null) return device.detail ?? "Niveau indisponible";
  const stale = device.stale ? ", dernier relevé" : "";
  return `${device.percent}%${stale}`;
}

const levels = ["Critique", "Faible", "Bon", "Plein"];

function batteryDisplay(device: Device) {
  const segments = device.percent == null ? levels.indexOf(device.detail ?? "") + 1 : 0;
  const value = device.percent == null ? levels[segments - 1] : `${device.percent}%`;
  const status = device.full ? "Chargé" : device.charging ? "Charge" : "";
  const text = status || value || "n.d.";
  const extra = status && (segments || device.charging) ? value ?? "" : "";
  return { segments, text, extra, icon: batteryMark(device, segments) };
}

function batteryMark(device: Device, segments: number): string {
  if (!settings.batteryIcon) return "";
  if (segments) {
    const tone = device.charging || device.full ? "charge" : segments === 1 ? "low" : segments === 2 ? "mid" : "";
    return `<span class="batt ${tone}" aria-hidden="true" style="display:inline-grid;grid-template-columns:repeat(4,1fr);gap:1px">${"<i></i>".repeat(segments)}</span>`;
  }
  const level = device.full ? 100 : device.percent;
  const fill = level == null ? 0 : Math.max(0, Math.min(100, level));
  const tone = device.charging || device.full ? "charge" : levelClass(device.percent);
  const empty = level == null ? " empty" : "";
  return `<span class="batt ${tone}${empty}" aria-hidden="true"><i style="width:${fill}%"></i></span>`;
}

function renderStart() {
  document.body.classList.add("start-mode");
  document.body.classList.remove("taskbar-mode");
  app.innerHTML = `
    <section class="shell start">
      <header class="brand">
        <strong>Periph</strong>
        <div class="brand-actions">
          <button class="icon-btn batt-toggle ${settings.batteryIcon ? "on" : ""}" data-battery aria-pressed="${settings.batteryIcon}" aria-label="Icône de batterie"></button>
          <button class="icon-btn" data-place="taskbar" aria-label="Barre des tâches">&#xE700;</button>
          <button class="icon-btn" data-hide aria-label="Masquer">&#xE8BB;</button>
        </div>
      </header>
      <div class="list-wrap">
        <div class="list" data-list></div>
        <div class="rail" data-rail><div class="thumb" data-thumb></div></div>
      </div>
      <footer class="footer">
        <button class="choice ${settings.placement === "taskbar" ? "active" : ""}" data-place="taskbar">
          <strong>Barre des tâches</strong>
          <span>Dans la barre</span>
        </button>
        <button class="choice ${settings.placement === "start" ? "active" : ""}" data-place="start">
          <strong>Menu Windows</strong>
          <span>Touche Windows</span>
        </button>
      </footer>
    </section>
  `;
  const list = app.querySelector<HTMLElement>("[data-list]")!;
  if (!devices.length) {
    list.innerHTML = `<p class="empty">Aucun périphérique sans fil détecté.</p>`;
  } else {
    list.innerHTML = devices
      .map((device) => {
        const { segments, text, extra, icon } = batteryDisplay(device);
        const meta = segments ? extra : label(device);
        const charging = device.charging || device.full;
        const width = charging ? 100 : Number(device.percent) || 0;
        const bar = segments ? "" : `<div class="bar ${charging ? "charge" : levelClass(device.percent)}"><i style="width:${width}%"></i></div>`;
        return `<article class="row">
          <div>
            <div class="name">${escapeHtml(device.name)}</div>
            ${meta ? `<div class="meta">${escapeHtml(meta)}</div>` : ""}
          </div>
          <div class="pct ${charging ? "charge" : ""}">${icon}${escapeHtml(text)}</div>
          ${bar}
        </article>`;
      })
      .join("");
  }
  bindScrollbar(list);
}

function renderTaskbar() {
  document.body.classList.add("taskbar-mode");
  document.body.classList.remove("start-mode");
  document.body.classList.toggle("taskbar-left", taskbarLeft);
  const chips = devices.length
    ? devices
        .map((device) => {
          const { text, extra, icon } = batteryDisplay(device);
          const level = extra ? `<small>${escapeHtml(extra)}</small>` : "";
          return `<div class="chip${device.charging || device.full ? " charge" : ""}" title="${escapeHtml(device.name)}"><b>${escapeHtml(shortName(device))}</b>${icon}<span>${escapeHtml(text)}</span>${level}</div>`;
        })
        .join("")
    : "";
  app.innerHTML = `
    <section class="shell taskbar">
      <div class="chips">${chips}</div>
    </section>
  `;
}

function shortName(device: Device): string {
  const name = device.name;
  if (/g502\s*x/i.test(name)) return /plus/i.test(name) ? "G502 X Plus" : "G502 X";
  const mx = name.match(/\bMX\s+(?:Master|Anywhere|Keys|Mechanical)\b(?:\s+(?:\d+[a-z]?|S|Mini|Plus|(?:for )?Mac)\b)*/i);
  if (mx) return mx[0].replace(/^MX\s+Anywhere/i, "Anywhere").replace(/Mechanical/i, "Mech").replace(/ for Mac/i, " Mac");
  if (/\bFalchion RX (?:Low Profile|LP)\b/i.test(name)) return "Falchion RX LP";
  if (/^ROG Strix Scope /i.test(name)) return name.slice(10).replace(/ Wireless$/i, "");
  if (/^ROG (Azoth|Falchion)/i.test(name)) return name.slice(4).replace(/ Low Profile$/i, " LP");
  if (/g733/i.test(name)) return "G733";
  if (/symm/i.test(name)) return "Symm 3";
  if (/k380/i.test(name)) return "K380";
  if (/xbox/i.test(name)) return "Xbox";
  return name.length > 14 ? `${name.slice(0, 13)}...` : name;
}

function escapeHtml(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function render() {
  const next = JSON.stringify({ settings, devices });
  if (next === drawn) return;
  drawn = next;
  if (settings.placement === "start") {
    document.body.classList.remove("taskbar-left");
    renderStart();
  } else renderTaskbar();
}

function bindScrollbar(list: HTMLElement) {
  const rail = app.querySelector<HTMLElement>("[data-rail]");
  const thumb = app.querySelector<HTMLElement>("[data-thumb]");
  if (!rail || !thumb) return;
  const sync = () => {
    const overflow = list.scrollHeight - list.clientHeight;
    if (overflow <= 2) {
      rail.classList.remove("show");
      return;
    }
    const ratio = list.clientHeight / list.scrollHeight;
    const thumbH = Math.max(28, Math.round(list.clientHeight * ratio));
    const maxTop = list.clientHeight - thumbH;
    const top = Math.round((list.scrollTop / overflow) * maxTop);
    thumb.style.height = `${thumbH}px`;
    thumb.style.transform = `translateY(${top}px)`;
  };
  const reveal = () => {
    sync();
    if (list.scrollHeight <= list.clientHeight + 2) return;
    rail.classList.add("show");
    window.clearTimeout(hideTimer);
    hideTimer = window.setTimeout(() => rail.classList.remove("show"), 480);
  };
  list.addEventListener("scroll", reveal);
  new ResizeObserver(sync).observe(list);
  sync();
}

app.addEventListener("click", async (event) => {
  const target = event.target as HTMLElement;
  if (target.closest("[data-hide]")) {
    await invoke("hide_overlay");
    return;
  }
  if (target.closest("[data-battery]")) {
    settings = await invoke<Settings>("set_battery_icon", { enabled: !settings.batteryIcon });
    render();
    return;
  }
  const place = target.closest<HTMLElement>("[data-place]");
  if (!place) return;
  const placement = place.dataset.place === "start" ? "start" : "taskbar";
  settings = await invoke<Settings>("set_placement", { placement });
  render();
});

function applyTheme(theme: Theme) {
  document.body.classList.toggle("light", !theme.dark);
  document.documentElement.style.setProperty("--accent", theme.accent);
}

async function boot() {
  applyTheme(await invoke<Theme>("get_theme"));
  taskbarLeft = await invoke<boolean>("taskbar_centered");
  settings = await invoke<Settings>("get_settings");
  settings.batteryIcon = settings.batteryIcon !== false;
  settings.launchAtStartup = settings.launchAtStartup !== false;
  devices = await invoke<Device[]>("get_devices");
  render();
  await listen<Device[]>("devices", (event) => {
    devices = event.payload;
    render();
  });
  await listen<Settings>("settings", (event) => {
    settings = event.payload;
    render();
  });
  await listen<boolean>("taskbar-centered", (event) => {
    taskbarLeft = event.payload;
    drawn = "";
    render();
  });
}

boot();
