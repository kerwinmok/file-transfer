"use strict";

const PIECE = 16 * 1024 * 1024;
const STALLED_AFTER = 20_000;
const CHECK_IN_EVERY = 4_000;

const page = {
  connection: document.getElementById("connection"),
  files: document.getElementById("files"),
  hint: document.getElementById("hint"),
  summary: document.getElementById("summary"),
  choose: document.getElementById("choose"),
  picker: document.getElementById("picker"),
  row: document.getElementById("row"),
};

// the key sits after the # in the link, so it never shows up in a request url
const key = new URLSearchParams(location.hash.slice(1)).get("k") ?? "";
const device = deviceId();
const items = [];
let running = false;
let expired = false;
let wakeUp = () => {};

class Rejected extends Error {
  constructor(status, body) {
    super(body?.error ?? `The PC answered with error ${status}`);
    this.status = status;
    this.body = body;
  }
}

function deviceId() {
  const fresh = Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) =>
    b.toString(16).padStart(2, "0"),
  ).join("");
  try {
    const saved = localStorage.getItem("device") ?? fresh;
    localStorage.setItem("device", saved);
    return saved;
  } catch {
    return fresh; // private browsing, so resuming only works until the page closes
  }
}

/** Sends a request. Uses xhr because fetch can't report upload progress. */
function request(method, path, { body = null, json = false, signal, onProgress } = {}) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    let stalled;
    const stillMoving = () => {
      clearTimeout(stalled);
      stalled = setTimeout(() => xhr.abort(), STALLED_AFTER);
    };
    const abort = () => xhr.abort();
    xhr.open(method, path);
    xhr.setRequestHeader("x-key", key);
    if (json) xhr.setRequestHeader("content-type", "application/json");
    xhr.upload.onprogress = (event) => {
      stillMoving();
      onProgress?.(event.loaded);
    };
    xhr.onload = () => {
      let answer = null;
      try {
        answer = JSON.parse(xhr.responseText);
      } catch {}
      if (xhr.status >= 200 && xhr.status < 300) resolve(answer);
      else reject(new Rejected(xhr.status, answer));
    };
    xhr.onerror = xhr.onabort = () => reject(new Error("The connection dropped"));
    xhr.onloadend = () => {
      clearTimeout(stalled);
      signal?.removeEventListener("abort", abort);
    };
    signal?.addEventListener("abort", abort);
    stillMoving();
    xhr.send(body);
  });
}

function begin(item) {
  const { name, size, lastModified } = item.file;
  const modified = Math.max(0, Math.trunc(lastModified || 0));
  return request("POST", "/api/uploads", {
    body: JSON.stringify({ device, name, size, modified }),
    json: true,
  });
}

/** Sends one file, picking up again after every dropped connection. */
async function send(item) {
  let failures = 0;
  let unsure = false; // true when the pc may have more than we know about
  while (!item.stop.signal.aborted) {
    try {
      if (!item.id) {
        const started = await begin(item);
        item.id = started.id;
        if (item.stop.signal.aborted) break;
        if (update(item, started)) return;
      } else if (unsure) {
        if (update(item, await request("GET", `/api/uploads/${item.id}`))) return;
      }
      unsure = false;

      const from = item.sent;
      const answer = await request("PUT", `/api/uploads/${item.id}?offset=${from}`, {
        body: item.file.slice(from, from + PIECE),
        signal: item.stop.signal,
        onProgress: (loaded) => {
          item.sent = Math.min(from + loaded, item.file.size);
          show(item, "sending");
        },
      });
      failures = 0;
      if (update(item, answer)) return;
    } catch (error) {
      if (item.stop.signal.aborted) break;
      if (error.status === 401) {
        linkExpired();
        return show(item, "failed", "Scan the new code on your PC, then choose this file again");
      }
      if (error.status === 404) item.id = null;
      else if (error.status && error.status !== 409) return show(item, "failed", error.message);
      else if (!error.status && !(await readable(item))) {
        return show(item, "failed", "Your phone couldn't read this file. Try choosing it again");
      }
      unsure = true;
      failures += 1;
      show(item, "waiting");
      await pause(Math.min(500 * 2 ** (failures - 1), 8_000));
    }
  }
  if (item.id) request("DELETE", `/api/uploads/${item.id}`).catch(() => {});
}

function update(item, answer) {
  item.sent = answer.done ? item.file.size : answer.received;
  show(item, answer.done ? "done" : "sending");
  return answer.done;
}

/** Phones can take access to a file away, which looks just like a network error. */
async function readable(item) {
  try {
    await item.file.slice(item.sent, item.sent + 1).arrayBuffer();
    return true;
  } catch {
    return false;
  }
}

/** Waits, but no longer than until the phone is back online or unlocked. */
function pause(ms) {
  return new Promise((resolve) => {
    wakeUp = resolve;
    setTimeout(resolve, ms);
  });
}

async function run() {
  if (running) return;
  running = true;
  let next;
  while (!expired && (next = items.find((item) => item.state === "queued"))) {
    show(next, "sending");
    await send(next);
  }
  running = false;
  summarise();
}

function add(files) {
  for (const file of files) {
    const row = page.row.content.firstElementChild.cloneNode(true);
    const item = { file, row, sent: 0, id: null, state: "queued", stop: new AbortController() };
    row.querySelector(".name").textContent = file.name;
    row.querySelector(".action").addEventListener("click", () => act(item));
    page.files.append(row);
    items.push(item);
    show(item, "queued");
  }
  page.hint.hidden = items.length > 0;
  run();
}

/** The button on each row cancels it, tries it again or clears it. */
function act(item) {
  if (item.state === "failed") {
    Object.assign(item, { id: null, sent: 0 });
    show(item, "queued");
    run();
    return;
  }
  item.stop.abort();
  wakeUp();
  item.row.remove();
  items.splice(items.indexOf(item), 1);
  page.hint.hidden = items.length > 0;
  summarise();
}

function show(item, state, problem) {
  item.state = state;
  const { row, file, sent } = item;
  const detail = {
    queued: `${size(file.size)}, waiting its turn`,
    sending: `${size(sent)} of ${size(file.size)}`,
    waiting: `Paused at ${size(sent)}, reconnecting…`,
    done: `${size(file.size)}, saved on your PC`,
    failed: problem,
  }[state];
  row.className = state;
  row.querySelector("progress").value = state === "done" ? 1 : file.size ? sent / file.size : 0;
  row.querySelector(".detail").textContent = detail;
  const action = { done: "Clear", failed: "Try again" }[state] ?? "Cancel";
  const button = row.querySelector(".action");
  if (button.textContent !== action) {
    button.textContent = action;
    button.setAttribute("aria-label", `${action} ${file.name}`);
  }
  summarise();
}

const speed = { at: 0, total: 0, rate: 0 };

/** Bytes per second, smoothed so the number doesn't jump around. */
function measure(total) {
  const now = performance.now();
  const seconds = (now - speed.at) / 1000;
  if (seconds < 1) return speed.rate;
  if (seconds > 5 || total < speed.total) speed.rate = 0;
  else {
    const latest = (total - speed.total) / seconds;
    speed.rate = speed.rate ? speed.rate * 0.7 + latest * 0.3 : latest;
  }
  Object.assign(speed, { at: now, total });
  return speed.rate;
}

function summarise() {
  const done = items.filter((item) => item.state === "done").length;
  const active = items.some((item) => ["queued", "sending", "waiting"].includes(item.state));
  const rate = measure(items.reduce((sum, item) => sum + item.sent, 0));
  page.summary.hidden = items.length === 0;
  page.summary.textContent = !active
    ? `${done} of ${items.length} sent`
    : `${done} of ${items.length} sent${rate ? `, ${size(rate)}/s` : ""}. Keep this page open and your screen on.`;
}

function size(bytes) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let unit = 0;
  while (bytes >= 1000 && unit < units.length - 1) {
    bytes /= 1000;
    unit += 1;
  }
  return `${bytes.toFixed(unit > 1 && bytes < 100 ? 1 : 0)} ${units[unit]}`;
}

function connection(text, kind) {
  if (page.connection.textContent === text) return;
  page.connection.textContent = text;
  page.connection.className = `connection ${kind}`;
}

function linkExpired() {
  expired = true;
  connection("This link has expired. Scan the code on your PC again.", "bad");
  page.choose.hidden = true;
}

async function checkIn() {
  if (expired) return;
  try {
    await request("GET", "/api/hello");
    connection("Connected", "good");
  } catch (error) {
    if (error.status === 401) return linkExpired();
    connection("Can't reach your PC. Is the app still open?", "bad");
  }
  setTimeout(checkIn, CHECK_IN_EVERY);
}

page.picker.addEventListener("change", () => {
  add(Array.from(page.picker.files));
  page.picker.value = ""; // so the same file can be chosen again
});
addEventListener("online", () => wakeUp());
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) wakeUp();
});
// scanning a new code while this page is open only changes the part after the #
addEventListener("hashchange", () => location.reload());
addEventListener("beforeunload", (event) => {
  if (running) event.preventDefault();
});

checkIn();
