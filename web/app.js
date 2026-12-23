"use strict";

// the public link is https and goes through cloudflare, which hands pieces over
// only once it has all of them
const remote = location.protocol === "https:";
const PIECE = (remote ? 8 : 16) * 1024 * 1024;
const STALLED_AFTER = remote ? 90_000 : 20_000;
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
const sleeping = new Set();
let expired = false;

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
    xhr.setRequestHeader("x-device", device);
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

/** Tells the PC about a file. Someone there has to accept it before it's sent. */
function offer(item) {
  const { name, size, lastModified } = item.file;
  const modified = Math.max(0, Math.trunc(lastModified || 0));
  return request("POST", "/api/uploads", {
    body: JSON.stringify({ name, size, modified }),
    json: true,
  });
}

/** Offers every new file straight away, so they can be accepted together. */
const offerAll = once(async () => {
  let item;
  while (!expired && (item = first("queued"))) {
    try {
      const answer = await offer(item);
      item.id = answer.id;
      if (item.stop.signal.aborted) withdraw(item);
      else follow(item, answer);
    } catch (error) {
      if (item.stop.signal.aborted) continue;
      if (isTemporary(error)) await pause(2_000);
      else refused(item, error);
    }
  }
});

/** Asks how files are doing that are waiting for the PC. */
const watch = once(async () => {
  while (!expired && (first("asking") || first("checking"))) {
    await pause(1_000);
    try {
      const answers = new Map((await request("GET", "/api/uploads")).map((a) => [a.id, a]));
      for (const item of items) {
        if (!["asking", "checking"].includes(item.state)) continue;
        const answer = answers.get(item.id);
        // gone when the finished list was cleared on the pc in the meantime
        if (answer) follow(item, answer);
        else if (item.state === "checking") show(item, "done");
        else retry(item);
      }
    } catch (error) {
      if (!isTemporary(error)) refused(first("asking") ?? first("checking"), error);
    }
  }
});

/** Shows what the PC said about a file, and starts sending once it's accepted. */
function follow(item, answer) {
  item.sent = answer.received;
  const state = { waiting: "asking", accepted: "ready", cancelled: "declined" }[answer.state];
  show(item, state ?? answer.state, answer.error);
  if (item.state === "ready") sendAll();
  if (item.state === "asking" || item.state === "checking") watch();
}

const sendAll = once(async () => {
  let item;
  while (!expired && (item = first("ready"))) await send(item);
});

/** Sends one accepted file, picking up again after every dropped connection. */
async function send(item) {
  let failures = 0;
  let unsure = false; // true when the pc may have more than we know about
  show(item, "sending");
  while (!item.stop.signal.aborted) {
    try {
      let answer;
      if (unsure) {
        answer = await request("GET", `/api/uploads/${item.id}`);
        unsure = false;
      } else {
        const from = item.sent;
        answer = await request("PUT", `/api/uploads/${item.id}?offset=${from}`, {
          body: item.file.slice(from, from + PIECE),
          signal: item.stop.signal,
          onProgress: (loaded) => {
            item.sent = Math.min(from + loaded, item.file.size);
            show(item, "sending");
          },
        });
        failures = 0;
      }
      if (answer.state !== "accepted") return follow(item, answer);
      item.sent = answer.received;
      show(item, "sending");
    } catch (error) {
      if (item.stop.signal.aborted) return;
      if (error.status === 409) {
        item.sent = error.body.received;
      } else if (error.status === 404) {
        return retry(item);
      } else if (!isTemporary(error)) {
        return refused(item, error);
      } else if (!(await readable(item))) {
        return show(item, "failed", "Your phone couldn't read this file. Try choosing it again");
      }
      unsure = true;
      failures += 1;
      show(item, "waiting");
      await pause(Math.min(500 * 2 ** (failures - 1), 8_000));
    }
  }
}

/** The tunnel answers with 502 and up when it can't reach the PC for a moment. */
function isTemporary(error) {
  return !error.status || error.status >= 502;
}

/** Handles an answer that trying again wouldn't change. */
function refused(item, error) {
  if (error.status === 401 || error.status === 403) linkExpired(error.body?.error);
  if (item && !expired) show(item, "failed", error.message);
}

function withdraw(item) {
  if (item.id) request("DELETE", `/api/uploads/${item.id}`).catch(() => {});
}

function retry(item) {
  Object.assign(item, { id: null, sent: 0 });
  show(item, "queued");
  offerAll();
}

function first(state) {
  return items.find((item) => item.state === state);
}

/** Makes calls while the function is still running do nothing. */
function once(work) {
  let running = false;
  return async () => {
    if (running) return;
    running = true;
    try {
      await work();
    } finally {
      running = false;
    }
  };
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
    const finish = () => {
      clearTimeout(timer);
      sleeping.delete(finish);
      resolve();
    };
    const timer = setTimeout(finish, ms);
    sleeping.add(finish);
  });
}

function wakeUp() {
  for (const finish of [...sleeping]) finish();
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
  offerAll();
}

/** The button on each row cancels it, tries it again or clears it. */
function act(item) {
  if (!expired && (item.state === "failed" || item.state === "declined")) return retry(item);
  if (item.state !== "done") {
    item.stop.abort();
    withdraw(item);
    wakeUp();
  }
  item.row.remove();
  items.splice(items.indexOf(item), 1);
  page.hint.hidden = items.length > 0;
  summarise();
}

function show(item, state, problem) {
  item.state = state;
  const { row, file, sent } = item;
  const detail = {
    queued: size(file.size),
    asking: `${size(file.size)}, waiting for you to accept it on your PC`,
    ready: `${size(file.size)}, accepted`,
    sending: `${size(sent)} of ${size(file.size)}`,
    waiting: `Paused at ${size(sent)}, reconnecting…`,
    checking: "Sent. Your PC is checking it…",
    done: `${size(file.size)}, saved on your PC`,
    declined: "Declined on your PC",
    failed: problem,
  }[state];
  const progress = file.size ? sent / file.size : 0;
  row.className = state;
  row.querySelector("progress").value = state === "done" ? 1 : progress;
  row.querySelector(".detail").textContent = detail;
  const again = { failed: "Try again", declined: "Ask again" }[state];
  const action = state === "done" || (again && expired) ? "Clear" : (again ?? "Cancel");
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

function isActive(item) {
  return !["done", "declined", "failed"].includes(item.state);
}

function summarise() {
  const done = items.filter((item) => item.state === "done").length;
  const active = items.some(isActive);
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

function linkExpired(reason) {
  expired = true;
  connection(reason ?? "This link has expired. Scan the code on your PC again.", "bad");
  page.choose.hidden = true;
  for (const item of items) giveUp(item);
  wakeUp();
}

/** Files on an old link can't go anywhere, so none should look like they're waiting. */
function giveUp(item) {
  if (item.state === "done") return;
  if (item.state === "declined") return show(item, "declined");
  item.stop.abort();
  const problem =
    item.state === "checking"
      ? "Sent, but the link expired. Look on your PC to see if it was saved"
      : "Scan the new code on your PC, then choose this file again";
  show(item, "failed", problem);
}

async function checkIn() {
  if (expired) return;
  try {
    await request("GET", "/api/hello");
    connection("Connected", "good");
  } catch (error) {
    if (error.status === 401 || error.status === 403) return linkExpired(error.body?.error);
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
  if (items.some(isActive)) event.preventDefault();
});

checkIn();
