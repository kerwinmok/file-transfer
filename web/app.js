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
