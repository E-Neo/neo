"use strict";

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn } = require("child_process");

const root = path.resolve(__dirname, "..");
const site = path.join(root, "target", "site");

function fail(message) {
  throw new Error(message);
}

function assert(condition, message) {
  if (!condition) fail(message);
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function contentType(file) {
  if (file.endsWith(".html")) return "text/html; charset=utf-8";
  if (file.endsWith(".js")) return "application/javascript; charset=utf-8";
  if (file.endsWith(".wasm")) return "application/wasm";
  if (file.endsWith(".neo")) return "text/plain; charset=utf-8";
  return "application/octet-stream";
}

async function startServer() {
  const server = http.createServer((req, res) => {
    try {
      const url = new URL(req.url, "http://127.0.0.1");
      const pathname = decodeURIComponent(url.pathname);
      if (pathname === "/favicon.ico") {
        res.writeHead(204);
        res.end();
        return;
      }
      if (!pathname.startsWith("/neo/")) {
        res.writeHead(404);
        res.end("not found");
        return;
      }
      let relative = pathname.slice("/neo/".length);
      if (relative === "") relative = "index.html";
      const file = path.resolve(site, relative);
      const checked = path.relative(site, file);
      if (checked.startsWith("..") || path.isAbsolute(checked)) {
        res.writeHead(403);
        res.end("forbidden");
        return;
      }
      fs.readFile(file, (err, data) => {
        if (err) {
          res.writeHead(404);
          res.end("not found");
          return;
        }
        res.writeHead(200, { "content-type": contentType(file) });
        res.end(data);
      });
    } catch (err) {
      res.writeHead(500);
      res.end(String(err));
    }
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  return { server, port: server.address().port };
}

function findChrome() {
  const candidates = [];
  if (process.env.CHROME_BIN) candidates.push(process.env.CHROME_BIN);
  candidates.push(
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/opt/google/chrome/chrome"
  );
  for (const dir of (process.env.PATH || "").split(path.delimiter)) {
    if (!dir) continue;
    candidates.push(path.join(dir, "google-chrome"));
    candidates.push(path.join(dir, "chromium"));
    candidates.push(path.join(dir, "chromium-browser"));
  }
  for (const candidate of candidates) {
    try {
      fs.accessSync(candidate, fs.constants.X_OK);
      return candidate;
    } catch (err) {
      // Try the next candidate.
    }
  }
  fail("no Chrome or Chromium executable found; set CHROME_BIN");
}

async function waitForDevToolsPort(profileDir, chrome, stderrLines) {
  const portFile = path.join(profileDir, "DevToolsActivePort");
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    if (chrome.exitCode !== null) {
      fail(
        "Chrome exited before opening DevTools: " +
          stderrLines.join("\n")
      );
    }
    if (fs.existsSync(portFile)) {
      const text = fs.readFileSync(portFile, "utf8").trim();
      const port = Number.parseInt(text.split(/\r?\n/)[0], 10);
      if (Number.isInteger(port) && port > 0) return port;
    }
    await sleep(50);
  }
  fail("timed out waiting for Chrome DevTools port");
}

async function findPageTarget(port) {
  const deadline = Date.now() + 10000;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      const response = await fetch("http://127.0.0.1:" + port + "/json/list");
      if (response.ok) {
        const targets = await response.json();
        const page = targets.find(
          (target) => target.type === "page" && target.webSocketDebuggerUrl
        );
        if (page) return page;
      }
    } catch (err) {
      lastError = err;
    }
    await sleep(50);
  }
  fail("timed out finding Chrome page target" + (lastError ? ": " + lastError : ""));
}

class CdpClient {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.handlers = new Map();
    this.closed = false;
    ws.addEventListener("message", (event) => {
      let message;
      try {
        message = JSON.parse(String(event.data));
      } catch (err) {
        return;
      }
      if (message.id) {
        const entry = this.pending.get(message.id);
        if (!entry) return;
        this.pending.delete(message.id);
        clearTimeout(entry.timer);
        if (message.error) {
          entry.reject(
            new Error(
              "CDP " +
                entry.method +
                ": " +
                (message.error.message || JSON.stringify(message.error))
            )
          );
        } else {
          entry.resolve(message.result || {});
        }
        return;
      }
      const handlers = this.handlers.get(message.method);
      if (handlers) {
        for (const handler of handlers) handler(message.params || {});
      }
    });
    ws.addEventListener("close", () => {
      this.closed = true;
      for (const entry of this.pending.values()) {
        clearTimeout(entry.timer);
        entry.reject(new Error("CDP connection closed during " + entry.method));
      }
      this.pending.clear();
    });
  }

  send(method, params = {}, timeoutMs = 30000) {
    if (this.closed) return Promise.reject(new Error("CDP connection is closed"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error("CDP timeout during " + method));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, method, timer });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  on(method, handler) {
    const handlers = this.handlers.get(method) || [];
    handlers.push(handler);
    this.handlers.set(method, handlers);
  }

  close() {
    if (!this.closed) this.ws.close();
  }
}

async function connectCdp(wsUrl) {
  const ws = new WebSocket(wsUrl);
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timed out opening CDP socket")), 10000);
    ws.addEventListener(
      "open",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true }
    );
    ws.addEventListener(
      "error",
      () => {
        clearTimeout(timer);
        reject(new Error("failed to open CDP socket"));
      },
      { once: true }
    );
  });
  return new CdpClient(ws);
}

async function run() {
  for (const required of ["index.html", "index.js", "neo.wasm"]) {
    const file = path.join(site, required);
    if (!fs.existsSync(file) || fs.statSync(file).size === 0) {
      fail("missing or empty " + file);
    }
  }

  const { server, port: httpPort } = await startServer();
  const profileDir = fs.mkdtempSync(path.join(os.tmpdir(), "neo-chrome-"));
  const downloadDir = fs.mkdtempSync(path.join(os.tmpdir(), "neo-download-"));
  const stderrLines = [];
  let chrome = null;
  let cdp = null;

  try {
    const chromeBin = findChrome();
    chrome = spawn(
      chromeBin,
      [
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--disable-background-networking",
        "--disable-background-timer-throttling",
        "--disable-renderer-backgrounding",
        "--disable-extensions",
        "--no-first-run",
        "--no-default-browser-check",
        "--remote-allow-origins=*",
        "--remote-debugging-port=0",
        "--user-data-dir=" + profileDir,
        "about:blank",
      ],
      { stdio: ["ignore", "ignore", "pipe"] }
    );
    chrome.stderr.on("data", (chunk) => {
      const text = String(chunk);
      stderrLines.push(text);
      if (stderrLines.length > 200) stderrLines.shift();
    });

    const debugPort = await waitForDevToolsPort(profileDir, chrome, stderrLines);
    const page = await findPageTarget(debugPort);
    cdp = await connectCdp(page.webSocketDebuggerUrl);

    const runtimeErrors = [];
    cdp.on("Runtime.exceptionThrown", (params) => {
      const details = params.exceptionDetails || {};
      runtimeErrors.push(
        (details.exception && details.exception.description) ||
          details.text ||
          "uncaught page exception"
      );
    });
    cdp.on("Runtime.consoleAPICalled", (params) => {
      if (params.type !== "error") return;
      const text = (params.args || [])
        .map((arg) => (arg.value !== undefined ? String(arg.value) : arg.description || ""))
        .join(" ");
      runtimeErrors.push(text || "console error");
    });
    cdp.on("Log.entryAdded", (params) => {
      const entry = params.entry || {};
      if (entry.level === "error") runtimeErrors.push(entry.text || "browser log error");
    });

    await cdp.send("Runtime.enable");
    await cdp.send("Page.enable");
    await cdp.send("Log.enable");

    const destination = "http://127.0.0.1:" + httpPort + "/neo/";
    await cdp.send("Page.navigate", { url: destination });

    async function evaluate(expression) {
      const result = await cdp.send("Runtime.evaluate", {
        expression,
        awaitPromise: true,
        returnByValue: true,
      });
      if (result.exceptionDetails) {
        const details = result.exceptionDetails;
        const description =
          (details.exception && details.exception.description) ||
          details.text ||
          "evaluation failed";
        throw new Error(description);
      }
      return result.result ? result.result.value : undefined;
    }

    async function waitFor(label, expression, timeoutMs = 30000, intervalMs = 100) {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        const value = await evaluate(expression);
        if (value) return value;
        await sleep(intervalMs);
      }
      const debug = await evaluate(`(() => {
        const status = document.getElementById("status");
        const output = document.getElementById("output");
        const editor = document.getElementById("editor");
        const highlight = document.getElementById("highlight");
        return JSON.stringify({
          status: status ? status.textContent : "",
          output: output ? output.textContent.slice(0, 200) : "",
          editorLength: editor ? editor.value.length : -1,
          highlightLength: highlight ? highlight.textContent.length : -1,
          spans: highlight ? highlight.querySelectorAll("span").length : -1,
        });
      })()`).catch(() => "");
      fail("timed out waiting for " + label + (debug ? " [" + debug + "]" : ""));
    }

    await waitFor(
      "playground readiness",
      `(() => {
        const status = document.getElementById("status");
        if (!status) return false;
        if (status.textContent === "Ready") return true;
        if (status.textContent === "Unavailable" || status.textContent === "Compiler error") {
          throw new Error(status.textContent + ": " + document.getElementById("output").textContent);
        }
        return false;
      })()`,
      45000
    );

    const initial = await evaluate(`(() => {
      const editor = document.getElementById("editor");
      const highlight = document.getElementById("highlight");
      const editorStyle = getComputedStyle(editor);
      const highlightStyle = getComputedStyle(highlight);
      const editorRect = editor.getBoundingClientRect();
      const highlightRect = highlight.getBoundingClientRect();
      const spans = Array.from(highlight.querySelectorAll("span"));
      const semantic = spans
        .map((span) => span.className)
        .filter((name) => /^tok-(type|type-param|function|constructor|local|field|method|trait|module)$/.test(name));
      return {
        status: document.getElementById("status").textContent,
        textMatches: highlight.textContent === editor.value,
        spanCount: spans.length,
        semanticClasses: Array.from(new Set(semantic)).sort(),
        compileDisabled: document.getElementById("compile").disabled,
        runDisabled: document.getElementById("run").disabled,
        downloadDisabled: document.getElementById("download").disabled,
        sameRect:
          editorRect.left === highlightRect.left &&
          editorRect.top === highlightRect.top &&
          editorRect.width === highlightRect.width &&
          editorRect.height === highlightRect.height,
        sameTypography:
          editorStyle.fontFamily === highlightStyle.fontFamily &&
          editorStyle.fontSize === highlightStyle.fontSize &&
          editorStyle.lineHeight === highlightStyle.lineHeight &&
          editorStyle.letterSpacing === highlightStyle.letterSpacing &&
          editorStyle.padding === highlightStyle.padding,
        whiteSpace: editorStyle.whiteSpace,
      };
    })()`);
    assert(initial.status === "Ready", "initial status was " + initial.status);
    assert(initial.textMatches, "highlight overlay text does not match the editor");
    assert(initial.spanCount > 0, "highlight overlay produced no spans");
    assert(initial.semanticClasses.length > 0, "highlight overlay produced no semantic token classes");
    assert(!initial.compileDisabled, "compile button should be enabled");
    assert(!initial.runDisabled, "run button should be enabled");
    assert(initial.downloadDisabled, "download button should start disabled");
    assert(initial.sameRect, "highlight and editor must occupy the same box");
    assert(initial.sameTypography, "highlight and editor typography must match");
    assert(initial.whiteSpace === "pre", "editor whitespace must be pre");

    const scrolled = await evaluate(`(async () => {
      const editor = document.getElementById("editor");
      const highlight = document.getElementById("highlight");
      editor.value = "// line\\n".repeat(140) + "fn main(): IO[U32] { IO::pure(7u32) }\\n";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const rendered = highlight.textContent === editor.value;
      const scrollable = editor.scrollHeight > editor.clientHeight;
      editor.scrollTop = Math.min(240, editor.scrollHeight - editor.clientHeight);
      editor.dispatchEvent(new Event("scroll"));
      await new Promise((resolve) => requestAnimationFrame(resolve));
      return {
        rendered,
        scrollable,
        sameScroll: highlight.scrollTop === editor.scrollTop,
        editorTop: editor.scrollTop,
        highlightTop: highlight.scrollTop,
      };
    })()`);
    assert(scrolled.rendered, "highlight did not rerender after editing");
    assert(scrolled.scrollable, "editor content should be scrollable for the scroll test");
    assert(
      scrolled.sameScroll,
      "highlight scroll did not track editor: " + JSON.stringify(scrolled)
    );

    const examples = [
      ["hello.neo", 7],
      ["floats.neo", 0],
      ["traits.neo", 42],
      ["proof.neo", 0],
    ];
    for (const [name, expectedCode] of examples) {
      const option = "examples/" + name;
      await evaluate(`(() => {
        const select = document.getElementById("example");
        select.value = ${JSON.stringify(option)};
        select.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await waitFor(
        "example load " + name,
        `(() => {
          const editor = document.getElementById("editor");
          const highlight = document.getElementById("highlight");
          const status = document.getElementById("status").textContent;
          return (
            status === "Loaded ${option}" &&
            editor.value.length > 0 &&
            highlight.textContent === editor.value &&
            highlight.querySelectorAll("span").length > 0
          );
        })()`,
        10000
      );
      await evaluate(`document.getElementById("run").click()`);
      await waitFor(
        "example run " + name,
        `(() => {
          const status = document.getElementById("status").textContent;
          const output = document.getElementById("output").textContent;
          if (status === "Compile failed" || status === "Runtime error" || status === "Compiler error" || status === "Timeout") {
            throw new Error(status + ": " + output);
          }
          return (
            status === "Ran successfully" &&
            output.includes("Program exit code: ${expectedCode}")
          );
        })()`,
        12000
      );
      const result = await evaluate(`(() => ({
        downloadDisabled: document.getElementById("download").disabled,
        textMatches: document.getElementById("highlight").textContent === document.getElementById("editor").value,
      }))()`);
      assert(!result.downloadDisabled, "download should be enabled after running " + name);
      assert(result.textMatches, "highlight lost sync for " + name);
    }

    try {
      await cdp.send("Browser.setDownloadBehavior", {
        behavior: "allow",
        downloadPath: downloadDir,
        eventsEnabled: true,
      });
    } catch (err) {
      await cdp.send("Page.setDownloadBehavior", {
        behavior: "allow",
        downloadPath: downloadDir,
      });
    }
    await evaluate(`document.getElementById("download").click()`);
    const downloadPath = path.join(downloadDir, "neo-program.wasm");
    const downloadDeadline = Date.now() + 10000;
    while (Date.now() < downloadDeadline) {
      if (fs.existsSync(downloadPath) && fs.statSync(downloadPath).size > 8) break;
      await sleep(100);
    }
    if (!fs.existsSync(downloadPath)) {
      fail("download did not produce neo-program.wasm");
    }
    const downloaded = fs.readFileSync(downloadPath);
    assert(downloaded.length > 8, "downloaded wasm is too small");
    assert(
      downloaded[0] === 0x00 &&
        downloaded[1] === 0x61 &&
        downloaded[2] === 0x73 &&
        downloaded[3] === 0x6d &&
        downloaded[4] === 0x01 &&
        downloaded[5] === 0x00 &&
        downloaded[6] === 0x00 &&
        downloaded[7] === 0x00,
      "download is not a wasm module"
    );

    await evaluate(`(() => {
      const editor = document.getElementById("editor");
      editor.value = "fn main(): IO[U32] { IO::pure(nope) }\\n";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
      document.getElementById("compile").click();
    })()`);
    await waitFor(
      "diagnostic rendering",
      `(() => {
        const status = document.getElementById("status").textContent;
        const output = document.getElementById("output").textContent;
        const editor = document.getElementById("editor");
        const highlight = document.getElementById("highlight");
        return (
          status === "Compile failed" &&
          output.includes("unknown name") &&
          document.getElementById("download").disabled &&
          highlight.textContent === editor.value
        );
      })()`,
      10000
    );

    const diagnosticText = await evaluate(`(() => {
      const status = document.getElementById("status");
      const output = document.getElementById("output");
      return status.textContent + ": " + output.textContent;
    })()`);
    assert(diagnosticText.includes("unknown name"), "diagnostic should name the unknown identifier");

    const timeoutHandled = await evaluate(`(async () => {
      const OriginalWorker = window.Worker;
      window.Worker = class {
        constructor() {
          this.onmessage = null;
          this.onerror = null;
        }
        postMessage() {}
        terminate() {}
      };
      try {
        const editor = document.getElementById("editor");
        editor.value = "fn main(): IO[U32] { IO::pure(7u32) }\\n";
        editor.dispatchEvent(new Event("input", { bubbles: true }));
        document.getElementById("run").click();
        const deadline = Date.now() + 5000;
        while (Date.now() < deadline) {
          const status = document.getElementById("status").textContent;
          const output = document.getElementById("output").textContent;
          if (status === "Timeout") {
            return output.includes("Execution timed out (3s).");
          }
          await new Promise((resolve) => setTimeout(resolve, 100));
        }
        return false;
      } finally {
        window.Worker = OriginalWorker;
      }
    })()`);
    assert(timeoutHandled, "nonresponsive Worker did not trigger the timeout state");

    await evaluate(`(() => {
      const editor = document.getElementById("editor");
      editor.value = "fn main(): IO[U32] { IO::pure(nope) }\\n";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await waitFor(
      "LSP diagnostics panel",
      `(() => {
        const items = Array.from(document.querySelectorAll("#diagnostics li"));
        return items.some((item) => item.textContent.includes("unknown name"));
      })()`,
      10000
    );

    await evaluate(`(() => {
      const editor = document.getElementById("editor");
      editor.value = "fn main(): IO[U32] {\\nIO::pure(7u32)\\n}\\n";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await waitFor(
      "LSP diagnostics clear",
      `document.querySelectorAll("#diagnostics li").length === 0`,
      10000
    );
    await evaluate(`document.getElementById("format").click()`);
    await waitFor(
      "LSP formatting",
      `document.getElementById("editor").value.includes("fn main(): IO[U32] { IO::pure(7u32) }")`,
      10000
    );

    await evaluate(`(() => {
      const editor = document.getElementById("editor");
      editor.value = "fn alpha(): U32 { 7u32 }\\nfn main(): IO[U32] { IO::pure(al) }\\n";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
      const offset = editor.value.lastIndexOf("al") + 2;
      editor.setSelectionRange(offset, offset);
      editor.dispatchEvent(new KeyboardEvent("keydown", {
        key: " ", code: "Space", ctrlKey: true, bubbles: true
      }));
    })()`);
    await waitFor(
      "LSP completion popup",
      `(() => {
        const box = document.getElementById("completion");
        return !box.hidden && box.textContent.includes("alpha");
      })()`,
      10000
    );
    await evaluate(`(() => {
      const box = document.getElementById("completion");
      const button = Array.from(box.querySelectorAll("button"))
        .find((item) => item.textContent === "alpha");
      if (button) button.click();
    })()`);
    await waitFor(
      "completion insertion",
      `(() => {
        const editor = document.getElementById("editor");
        return editor.value.includes("alpha") && document.getElementById("completion").hidden;
      })()`,
      10000
    );

    await evaluate(`(() => {
      const editor = document.getElementById("editor");
      const offset = editor.value.lastIndexOf("alpha") + 1;
      editor.setSelectionRange(offset, offset);
      editor.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
    })()`);
    await waitFor(
      "LSP hover panel",
      `(() => {
        const info = document.getElementById("hover-info");
        return !info.hidden && info.textContent.includes("alpha");
      })()`,
      10000
    );

    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: 375,
      height: 800,
      deviceScaleFactor: 1,
      mobile: true,
    });
    const mobileLayout = await evaluate(`(() => ({
      innerWidth: window.innerWidth,
      scrollWidth: document.documentElement.scrollWidth,
      wrapHeight: document.querySelector(".editor-wrap").getBoundingClientRect().height,
    }))()`);
    assert(
      mobileLayout.scrollWidth <= mobileLayout.innerWidth + 1,
      "page overflows horizontally at 375px: " + JSON.stringify(mobileLayout)
    );
    assert(mobileLayout.wrapHeight >= 280, "mobile editor became too short");

    await cdp.send("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-color-scheme", value: "dark" }],
    });
    const darkMode = await evaluate(`(() => ({
      variable: getComputedStyle(document.documentElement).getPropertyValue("--bg").trim(),
      bodyBackground: getComputedStyle(document.body).backgroundColor,
    }))()`);
    assert(
      darkMode.variable.toLowerCase() === "#11151b",
      "dark mode background variable was " + darkMode.variable
    );

    await sleep(100);
    assert(
      runtimeErrors.length === 0,
      "browser reported errors:\n" + runtimeErrors.join("\n")
    );

    console.log("site-browser-smoke: ok");
  } finally {
    if (cdp) cdp.close();
    if (chrome && chrome.exitCode === null) {
      chrome.kill("SIGTERM");
      await new Promise((resolve) => {
        const timer = setTimeout(() => {
          if (chrome.exitCode === null) chrome.kill("SIGKILL");
          resolve();
        }, 5000);
        chrome.once("exit", () => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
    await new Promise((resolve) => server.close(resolve));
    fs.rmSync(profileDir, { recursive: true, force: true });
    fs.rmSync(downloadDir, { recursive: true, force: true });
  }
}

run().catch((err) => {
  console.error("site-browser-smoke: " + String(err && err.stack ? err.stack : err));
  process.exit(1);
});
