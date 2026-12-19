// Haze Remote: the phone's side of remote approval (served by the remote bridge, remote/web.rs).
"use strict";

const $ = (id) => document.getElementById(id);
const TOKEN = "haze.token";
let token = localStorage.getItem(TOKEN);
let last = "";
let timer = 0;
const open = new Set(); // terminals whose screen is shown
const screens = new Map(); // terminal → its last screen, shown while a newer one loads
let touched = 0; // when the user last scrolled or touched: no redraw under their finger
for (const ev of ["touchstart", "touchmove", "scroll", "wheel"]) {
  addEventListener(ev, () => (touched = Date.now()), { passive: true, capture: true });
}
addEventListener("touchend", () => (touched = Date.now()), { passive: true, capture: true });

// The service worker reads the token from IndexedDB (it has no localStorage).
function idb(write) {
  return new Promise((resolve) => {
    const req = indexedDB.open("haze", 1);
    req.onupgradeneeded = () => req.result.createObjectStore("kv");
    req.onerror = () => resolve(null);
    req.onsuccess = () => {
      const tx = req.result.transaction("kv", "readwrite");
      if (write === null) tx.objectStore("kv").delete("token");
      else tx.objectStore("kv").put(write, "token");
      tx.oncomplete = () => resolve(null);
    };
  });
}

async function api(path, body) {
  const res = await fetch(path, {
    method: body === undefined ? "GET" : "POST",
    headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (res.status === 401) {
    forget();
    throw new Error(data.error || "Not paired");
  }
  if (!res.ok) throw new Error(data.error || "HTTP " + res.status);
  return data;
}

function forget() {
  token = null;
  localStorage.removeItem(TOKEN);
  void idb(null);
  show();
}

function el(tag, attrs, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === "class") e.className = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null && v !== false) e.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) if (c !== null && c !== undefined && c !== false) e.append(c instanceof Node ? c : String(c));
  return e;
}

function toast(text, bad) {
  const e = $("error");
  e.textContent = text;
  e.style.color = bad ? "" : "var(--ok)";
  clearTimeout(toast.t);
  toast.t = setTimeout(() => (e.textContent = ""), 4000);
}

async function act(body, button) {
  if (button) button.disabled = true;
  try {
    const r = await api("/api/act", body);
    toast(r.ok);
    last = "";
    await refresh();
  } catch (e) {
    toast(e.message, true);
  } finally {
    if (button) button.disabled = false;
  }
}

function replyBox(placeholder, send) {
  const input = el("input", { placeholder, enterkeyhint: "send" });
  const go = el("button", { class: "primary" }, "Send");
  const submit = () => {
    const text = input.value.trim();
    if (!text) return;
    input.value = "";
    void send(text, go);
  };
  go.addEventListener("click", submit);
  input.addEventListener("keydown", (e) => e.key === "Enter" && submit());
  return el("div", { class: "reply" }, input, go);
}

function keyRow(keys, send) {
  return el("div", { class: "row" }, keys.map((k) => el("button", { class: "key", onclick: (e) => send(k.name, e.currentTarget) }, k.label)));
}

const TITLES = {
  approval: (i) => `${i.agentName} asks to use ${i.tool || "a tool"}`,
  waiting: (i) => `${i.agentName} needs you`,
  done: (i) => (i.error ? `${i.agentName} stopped` : `${i.agentName} finished`),
};

function time(ms) {
  return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

function itemCard(i, keys) {
  const card = el(
    "div",
    { class: `card ${i.kind}${i.pending ? " pending" : ""}${i.live ? "" : " done"}`, id: "item-" + i.id },
    el("div", { class: "title" }, TITLES[i.kind](i)),
    el("div", { class: "muted" }, [i.place, time(i.at)].filter(Boolean).join(" · ")),
    i.message && el("div", { class: i.kind === "waiting" ? "question" : "muted" }, i.message),
    i.detail && el("pre", { "data-key": i.id + ":detail" }, i.detail),
    i.screen && i.live && el("pre", { "data-key": i.id + ":screen", "data-tail": "" }, i.screen),
  );
  if (i.outcome) card.append(el("div", { class: "outcome" }, i.outcome));
  if (i.kind === "approval" && i.pending) {
    card.append(
      el(
        "div",
        { class: "row grow" },
        el("button", { class: "ok", onclick: (e) => act({ action: "allow", id: i.id }, e.currentTarget) }, "Allow"),
        el("button", { class: "bad", onclick: (e) => act({ action: "deny", id: i.id }, e.currentTarget) }, "Deny"),
      ),
      replyBox("Deny with a reason…", (text, b) => act({ action: "deny", id: i.id, message: text }, b)),
    );
  } else if (i.kind === "waiting" && i.live) {
    // A question's options as named buttons (key n picks option n), then the keys to move and confirm.
    const choices = (i.choices || []).slice(0, 9);
    if (choices.length) {
      card.append(
        el(
          "div",
          { class: "choices" },
          choices.map((label, n) =>
            el("button", { class: "choice", onclick: (e) => act({ action: "keys", id: i.id, key: String(n + 1) }, e.currentTarget) }, `${n + 1} · ${label}`),
          ),
        ),
      );
    }
    const rest = choices.length ? keys.filter((k) => !/^\d$/.test(k.name)) : keys;
    card.append(
      keyRow(rest, (key, b) => act({ action: "keys", id: i.id, key }, b)),
      replyBox("Type into the terminal…", (text, b) => act({ action: "text", id: i.id, text }, b)),
    );
  } else if (i.kind === "done" && i.live && i.terminal) {
    card.append(replyBox("Next prompt…", (text, b) => act({ action: "text", id: i.id, text }, b)));
  }
  return card;
}

function agentCard(a, keys, details) {
  const screen = el(
    "pre",
    { class: open.has(a.terminal) ? "" : "hidden", "data-key": "terminal:" + a.terminal, "data-tail": "" },
    screens.get(a.terminal) || "…",
  );
  const toggle = el("button", {}, open.has(a.terminal) ? "Hide Terminal" : "Show Terminal");
  const loadScreen = async () => {
    let text;
    try {
      text = (await api("/api/screen?terminal=" + encodeURIComponent(a.terminal))).screen || "(empty)";
    } catch (e) {
      text = e.message;
    }
    // This card may have been redrawn meanwhile: fill the one on screen.
    const shown = document.querySelector(`pre[data-key="terminal:${CSS.escape(a.terminal)}"]`) || screen;
    if (text === shown.textContent) return;
    const atEnd = shown.scrollTop + shown.clientHeight >= shown.scrollHeight - 4;
    screens.set(a.terminal, text);
    shown.textContent = text;
    if (atEnd) shown.scrollTop = shown.scrollHeight;
  };
  toggle.addEventListener("click", () => {
    if (open.has(a.terminal)) open.delete(a.terminal);
    else open.add(a.terminal);
    last = "";
    void refresh();
  });
  if (open.has(a.terminal)) void loadScreen();
  return el(
    "div",
    { class: "card" },
    el("div", { class: "title" }, el("span", { class: "dot " + a.state }), `${a.agentName} · ${a.state}`),
    el("div", { class: "muted" }, a.place),
    a.message && el("div", { class: "muted" }, a.message),
    details && toggle,
    screen,
    open.has(a.terminal) && keyRow(keys, (key, b) => act({ action: "keys", terminal: a.terminal, key }, b)),
    open.has(a.terminal) && replyBox("Type into the terminal…", (text, b) => act({ action: "text", terminal: a.terminal, text }, b)),
  );
}

function typing() {
  const a = document.activeElement;
  return a && a.tagName === "INPUT" && a.value !== "";
}

async function refresh(poll) {
  if (!token) return;
  let s;
  try {
    s = await api("/api/state");
  } catch (e) {
    $("status").textContent = "Cannot reach Haze: " + e.message;
    return;
  }
  const text = JSON.stringify(s);
  if (text === last || typing()) return;
  // The regular check waits while you scroll: it tries again next round.
  if (poll && Date.now() - touched < 1500 && last !== "") return;
  last = text;
  keepingScroll(() => render(s));
}

/// Redraws without moving: the page and each box keep where they were
/// scrolled (a terminal box new to the page starts at its end, like a terminal).
function keepingScroll(draw) {
  const y = scrollY;
  const boxes = new Map();
  for (const pre of document.querySelectorAll("pre[data-key]")) {
    const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 4;
    boxes.set(pre.dataset.key, { top: pre.scrollTop, left: pre.scrollLeft, atEnd });
  }
  draw();
  for (const pre of document.querySelectorAll("pre[data-key]")) {
    const was = boxes.get(pre.dataset.key);
    if (was && !was.atEnd) {
      pre.scrollTop = was.top;
      pre.scrollLeft = was.left;
    } else if (was || pre.hasAttribute("data-tail")) {
      pre.scrollTop = pre.scrollHeight;
    }
  }
  scrollTo(0, y);
}

function render(s) {
  const away = $("away");
  away.classList.toggle("hidden", s.when !== "away");
  away.textContent = s.away ? "I'm Back" : "I'm Away";
  away.onclick = (e) => act({ action: "away", on: !s.away }, e.currentTarget);
  $("status").textContent = s.active
    ? "Agents' requests come here now."
    : s.when === "always"
      ? "Agents' requests come here."
      : "You are at the computer: requests stay in the terminal. Tap I'm Away to get them here.";
  const items = $("items");
  items.replaceChildren(...s.items.map((i) => itemCard(i, s.keys)));
  if (!s.items.length) items.append(el("div", { class: "muted" }, "Nothing yet. What agents need from you shows up here."));
  $("agents").replaceChildren(...s.agents.map((a) => agentCard(a, s.keys, s.details)));
  $("agents-title").classList.toggle("hidden", !s.agents.length);
  void showNotice(s.vapidKey);
  const target = location.hash.match(/item=([\w-]+)/);
  if (target) {
    document.getElementById("item-" + target[1])?.scrollIntoView({ block: "center" });
    history.replaceState(null, "", "/");
  }
}

function b64urlBytes(s) {
  const b = atob(s.replace(/-/g, "+").replace(/_/g, "/") + "===".slice((s.length + 3) % 4));
  return Uint8Array.from(b, (c) => c.charCodeAt(0));
}

const ios = /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);
const standalone = matchMedia("(display-mode: standalone)").matches || navigator.standalone === true;

async function showNotice(vapidKey) {
  const notice = $("notice");
  const say = (...children) => {
    notice.replaceChildren(...children);
    notice.classList.remove("hidden");
  };
  if (!("serviceWorker" in navigator) || !("PushManager" in window)) {
    if (ios && !standalone) {
      return say(
        el("div", { class: "title" }, "Get notifications"),
        el("div", { class: "muted" }, "On iPhone and iPad, notifications need Haze on the Home Screen: tap Share, then Add to Home Screen. Open Haze from there and pair it again (it keeps its own sign-in)."),
      );
    }
    return say(el("div", { class: "muted" }, "This browser cannot show notifications: keep this page open, or use another browser."));
  }
  const reg = await navigator.serviceWorker.ready;
  const sub = await reg.pushManager.getSubscription();
  if (sub && Notification.permission === "granted") return notice.classList.add("hidden");
  if (Notification.permission === "denied") {
    return say(el("div", { class: "muted" }, "Notifications are blocked for this site. Allow them in the browser's or system's settings."));
  }
  say(
    el("div", { class: "title" }, "Get notifications"),
    el("div", { class: "muted" }, "So the phone tells you when an agent needs you."),
    el("button", { class: "primary", onclick: () => void subscribe(vapidKey) }, "Turn On Notifications"),
  );
}

async function subscribe(vapidKey) {
  try {
    if ((await Notification.requestPermission()) !== "granted") return toast("Notifications were not allowed.", true);
    const reg = await navigator.serviceWorker.ready;
    const sub = await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: b64urlBytes(vapidKey) });
    await api("/api/subscribe", sub.toJSON());
    toast("Notifications are on.");
    last = "";
    void refresh();
  } catch (e) {
    toast(e.message, true);
  }
}

async function pair() {
  const code = $("pair-code").value.trim();
  if (!code) return;
  $("pair-go").disabled = true;
  try {
    const res = await fetch("/api/pair", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ code, name: $("pair-name").value.trim() || defaultName() }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.error || "HTTP " + res.status);
    token = data.token;
    localStorage.setItem(TOKEN, token);
    await idb(token);
    history.replaceState(null, "", "/");
    show();
  } catch (e) {
    $("pair-error").textContent = e.message;
  } finally {
    $("pair-go").disabled = false;
  }
}

function defaultName() {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return "iPhone";
  if (/iPad/.test(ua) || ios) return "iPad";
  if (/Android/.test(ua)) return "Android";
  return "Browser";
}

function show() {
  $("pair").classList.toggle("hidden", !!token);
  $("app").classList.toggle("hidden", !token);
  $("away").classList.add("hidden");
  clearInterval(timer);
  if (token) {
    last = "";
    void refresh();
    timer = setInterval(() => document.visibilityState === "visible" && void refresh(true), 2500);
  } else {
    const code = location.hash.match(/pair=([\w-]+)/);
    if (code) $("pair-code").value = code[1];
  }
}

$("pair-go").addEventListener("click", () => void pair());
$("pair-code").addEventListener("keydown", (e) => e.key === "Enter" && void pair());
$("unpair").addEventListener("click", async () => {
  if (!confirm("Unpair this device? It stops getting requests from Haze.")) return;
  try {
    await api("/api/unpair", {});
  } catch {
    /* forgotten here anyway */
  }
  const reg = await navigator.serviceWorker?.ready;
  (await reg?.pushManager.getSubscription())?.unsubscribe();
  forget();
});
document.addEventListener("visibilitychange", () => document.visibilityState === "visible" && void refresh());
window.addEventListener("hashchange", () => void refresh());
if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});
if (token) void idb(token);
show();
