(async function () {
  "use strict";

  var editor = document.getElementById("editor");
  var highlight = document.getElementById("highlight");
  var output = document.getElementById("output");
  var status = document.getElementById("status");
  var compileButton = document.getElementById("compile");
  var runButton = document.getElementById("run");
  var downloadButton = document.getElementById("download");
  var exampleSelect = document.getElementById("example");
  var encoder = new TextEncoder();
  var decoder = new TextDecoder();
  var exports = null;
  var downloadUrl = null;
  var pendingHighlight = false;
  var activeWorker = null;

  var tokenClasses = [
    "",
    "tok-comment",
    "tok-keyword",
    "tok-number",
    "tok-string",
    "tok-bytes",
    "tok-op",
    "tok-punct",
    "tok-invalid",
    "tok-ident",
    "tok-type",
    "tok-type-param",
    "tok-function",
    "tok-constructor",
    "tok-local",
    "tok-field",
    "tok-method",
    "tok-trait",
    "tok-module"
  ];

  function allocBytes(bytes) {
    var ptr = exports.neo_alloc(Math.max(1, bytes.length));
    new Uint8Array(exports.memory.buffer, ptr, bytes.length).set(bytes);
    var desc = exports.neo_alloc(12);
    var dv = new DataView(exports.memory.buffer);
    dv.setUint32(desc, ptr, true);
    dv.setUint32(desc + 4, 0, true);
    dv.setUint32(desc + 8, bytes.length, true);
    return desc;
  }

  function readBytes(desc) {
    var dv = new DataView(exports.memory.buffer);
    var ptr = dv.getUint32(desc, true);
    var len = dv.getUint32(desc + 8, true);
    return new Uint8Array(exports.memory.buffer, ptr, len).slice();
  }

  function syncScroll() {
    highlight.scrollTop = editor.scrollTop;
    highlight.scrollLeft = editor.scrollLeft;
  }

  function renderHighlight() {
    if (!exports) return;
    try {
      var source = encoder.encode(editor.value);
      var tokenBytes = readBytes(exports.neo_tokens(allocBytes(source)));
      var dv = new DataView(tokenBytes.buffer, tokenBytes.byteOffset, tokenBytes.byteLength);
      var frag = document.createDocumentFragment();
      for (var i = 0; i + 12 <= tokenBytes.length; i += 12) {
        var start = dv.getUint32(i, true);
        var end = dv.getUint32(i + 4, true);
        var kind = dv.getUint32(i + 8, true);
        var text = decoder.decode(source.subarray(start, end));
        if (kind === 0 || !tokenClasses[kind]) {
          frag.appendChild(document.createTextNode(text));
        } else {
          var span = document.createElement("span");
          span.className = tokenClasses[kind];
          span.textContent = text;
          frag.appendChild(span);
        }
      }
      highlight.replaceChildren(frag);
      syncScroll();
    } catch (err) {
      highlight.textContent = editor.value;
    }
  }

  function scheduleHighlight() {
    if (pendingHighlight) return;
    pendingHighlight = true;
    requestAnimationFrame(function () {
      pendingHighlight = false;
      renderHighlight();
    });
  }

  function parseResult(bytes) {
    var dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    var resultStatus = dv.getUint32(0, true);
    var diagLen = dv.getUint32(4, true);
    var wasmLen = dv.getUint32(8, true);
    var diagStart = 12;
    var wasmStart = diagStart + diagLen;
    return {
      status: resultStatus,
      diagnostic: decoder.decode(bytes.subarray(diagStart, wasmStart)),
      wasm: bytes.slice(wasmStart, wasmStart + wasmLen)
    };
  }

  function compileSource() {
    var source = encoder.encode(editor.value);
    return parseResult(readBytes(exports.neo_compile(allocBytes(source))));
  }

  function setDownload(wasm) {
    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
    downloadUrl = URL.createObjectURL(new Blob([wasm], { type: "application/wasm" }));
    downloadButton.disabled = wasm.length === 0;
    downloadButton.onclick = function () {
      if (!downloadUrl) return;
      var link = document.createElement("a");
      link.href = downloadUrl;
      link.download = "neo-program.wasm";
      link.click();
    };
  }

  function stopWorker() {
    if (activeWorker) {
      activeWorker.terminate();
      activeWorker = null;
    }
  }

  function runWasm(wasm) {
    stopWorker();
    var workerSource = [
      "self.onmessage = async function (e) {",
      "  try {",
      "    const result = await WebAssembly.instantiate(e.data, {});",
      "    const code = result.instance.exports.neo_run ? result.instance.exports.neo_run() : 0;",
      "    self.postMessage({ ok: true, code: code });",
      "  } catch (err) {",
      "    self.postMessage({ ok: false, error: String(err) });",
      "  }",
      "};"
    ].join("\n");
    var url = URL.createObjectURL(new Blob([workerSource], { type: "text/javascript" }));
    var worker = new Worker(url);
    activeWorker = worker;
    URL.revokeObjectURL(url);
    var timer = setTimeout(function () {
      if (activeWorker === worker) {
        worker.terminate();
        activeWorker = null;
        output.textContent = "Execution timed out (3s).";
        status.textContent = "Timeout";
      }
    }, 3000);
    worker.onmessage = function (event) {
      clearTimeout(timer);
      worker.terminate();
      if (activeWorker === worker) activeWorker = null;
      if (event.data.ok) {
        output.textContent = "Program exit code: " + event.data.code;
        status.textContent = "Ran successfully";
      } else {
        output.textContent = "Runtime error:\n" + event.data.error;
        status.textContent = "Runtime error";
      }
    };
    worker.onerror = function (event) {
      clearTimeout(timer);
      worker.terminate();
      if (activeWorker === worker) activeWorker = null;
      output.textContent = "Runtime error:\n" + (event.message || "worker failed");
      status.textContent = "Runtime error";
    };
    worker.postMessage(wasm);
  }

  function compileAndShow() {
    if (!exports) return null;
    try {
      var result = compileSource();
      if (result.status !== 0) {
        output.textContent = result.diagnostic;
        status.textContent = "Compile failed";
        setDownload(new Uint8Array(0));
        return null;
      }
      output.textContent = "Compiled successfully (" + result.wasm.length + " bytes).";
      status.textContent = "Ready";
      setDownload(result.wasm);
      return result;
    } catch (err) {
      output.textContent = "Compiler error:\n" + String(err);
      status.textContent = "Compiler error";
      return null;
    }
  }

  editor.addEventListener("input", scheduleHighlight);
  editor.addEventListener("scroll", syncScroll);
  editor.addEventListener("keydown", function (event) {
    if (event.key === "Tab") {
      event.preventDefault();
      var start = editor.selectionStart;
      var end = editor.selectionEnd;
      editor.setRangeText("    ", start, end, "end");
      scheduleHighlight();
    }
  });

  compileButton.addEventListener("click", function () {
    compileAndShow();
  });

  runButton.addEventListener("click", function () {
    var result = compileAndShow();
    if (result) runWasm(result.wasm);
  });

  exampleSelect.addEventListener("change", async function () {
    try {
      var response = await fetch(exampleSelect.value);
      if (!response.ok) throw new Error("HTTP " + response.status);
      editor.value = await response.text();
      output.textContent = "";
      status.textContent = "Loaded " + exampleSelect.value;
      setDownload(new Uint8Array(0));
      scheduleHighlight();
    } catch (err) {
      output.textContent = "Could not load example: " + String(err);
    }
  });

  try {
    var response = await fetch("neo.wasm");
    if (!response.ok) throw new Error("HTTP " + response.status);
    var wasm = await response.arrayBuffer();
    var installed = await WebAssembly.instantiate(wasm, {});
    exports = installed.instance.exports;
    if (exports.neo_abi_version() !== 1) {
      throw new Error("Unsupported playground ABI version");
    }
    compileButton.disabled = false;
    runButton.disabled = false;
    status.textContent = "Ready";
    renderHighlight();
  } catch (err) {
    status.textContent = "Unavailable";
    output.textContent = "Could not load the Neo compiler:\n" + String(err);
  }
})();
