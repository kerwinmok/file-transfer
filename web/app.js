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

checkIn();
