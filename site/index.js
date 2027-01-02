(async function () {
  "use strict";

  var editor = document.getElementById("editor");
  var highlight = document.getElementById("highlight");
  var output = document.getElementById("output");
  var status = document.getElementById("status");
  var compileButton = document.getElementById("compile");
  var runButton = document.getElementById("run");
  var formatButton = document.getElementById("format");
  var downloadButton = document.getElementById("download");
  var exampleSelect = document.getElementById("example");
  var diagnosticsList = document.getElementById("diagnostics");
  var hoverInfo = document.getElementById("hover-info");
  var completionBox = document.getElementById("completion");
  var encoder = new TextEncoder();
  var decoder = new TextDecoder();
  var exports = null;
  var downloadUrl = null;
  var activeWorker = null;
  var highlightSeq = 0;
  var lspStateBytes = null;
  var lspPending = new Map();
  var lspNextId = 1;
  var lspReady = false;
  var docUri = "file:///playground/main.neo";
  var docOpen = false;
  var docVersion = 1;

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

  function positionAt(text, offset) {
    var before = text.slice(0, offset);
    var lines = before.split("\n");
    return { line: lines.length - 1, character: lines[lines.length - 1].length };
  }

  function renderDiagnostics(diags) {
    diagnosticsList.replaceChildren();
    if (!diags || !diags.length) return;
    for (var i = 0; i < diags.length; i++) {
      var diag = diags[i];
      var range = diag.range || { start: { line: 0, character: 0 } };
      var li = document.createElement("li");
      var severity = diag.severity === 2 ? "warning" : "error";
      li.className = severity;
      li.textContent =
        (range.start.line + 1) +
        ":" +
        (range.start.character + 1) +
        " " +
        severity +
        ": " +
        (diag.message || "");
      diagnosticsList.appendChild(li);
    }
  }

  function lspHandleMessage(message) {
    if (
      message.id !== undefined &&
      message.id !== null &&
      lspPending.has(message.id)
    ) {
      var pending = lspPending.get(message.id);
      lspPending.delete(message.id);
      if (message.error) {
        pending.reject(new Error(message.error.message || "LSP error"));
      } else {
        pending.resolve(message.result);
      }
      return;
    }
    if (message.method === "textDocument/publishDiagnostics") {
      var params = message.params || {};
      if (params.uri === docUri) renderDiagnostics(params.diagnostics || []);
    }
  }

  function lspSend(message) {
    if (!exports || !lspStateBytes) throw new Error("LSP engine is not ready");
    var stateDesc = allocBytes(lspStateBytes);
    var messageDesc = allocBytes(encoder.encode(JSON.stringify(message)));
    var envelope = readBytes(exports.neo_lsp_message(stateDesc, messageDesc));
    var dv = new DataView(envelope.buffer, envelope.byteOffset, envelope.byteLength);
    var stateLen = dv.getUint32(0, true);
    var outLen = dv.getUint32(4, true);
    lspStateBytes = envelope.slice(8, 8 + stateLen);
    var outText = decoder.decode(
      envelope.subarray(8 + stateLen, 8 + stateLen + outLen)
    );
    if (!outText) return;
    var lines = outText.split("\n");
    for (var i = 0; i < lines.length; i++) {
      if (!lines[i].trim()) continue;
      try {
        lspHandleMessage(JSON.parse(lines[i]));
      } catch (err) {
        // Ignore malformed transport output; compiler errors surface elsewhere.
      }
    }
  }

  function lspRequest(method, params) {
    return new Promise(function (resolve, reject) {
      var id = lspNextId++;
      lspPending.set(id, { resolve: resolve, reject: reject });
      try {
        lspSend({ jsonrpc: "2.0", id: id, method: method, params: params });
      } catch (err) {
        lspPending.delete(id);
        reject(err);
      }
    });
  }

  function lspNotify(method, params) {
    lspSend({ jsonrpc: "2.0", method: method, params: params });
  }

  function syncDocument(text) {
    if (!lspReady) return;
    if (!docOpen) {
      docOpen = true;
      lspNotify("textDocument/didOpen", {
        textDocument: {
          uri: docUri,
          languageId: "neo",
          version: docVersion,
          text: text
        }
      });
    } else {
      docVersion += 1;
      lspNotify("textDocument/didChange", {
        textDocument: { uri: docUri, version: docVersion },
        contentChanges: [{ text: text }]
      });
    }
  }

  function renderHighlightTokens(data) {
    var source = editor.value;
    var lineStarts = [0];
    for (var i = 0; i < source.length; i++) {
      if (source.charAt(i) === "\n") lineStarts.push(i + 1);
    }
    var fragment = document.createDocumentFragment();
    var cursor = 0;
    var prevLine = 0;
    var prevChar = 0;
    for (var index = 0; index + 5 <= data.length; index += 5) {
      var deltaLine = data[index];
      var deltaStart = data[index + 1];
      var length = data[index + 2];
      var kind = data[index + 3];
      var line = prevLine + deltaLine;
      var character = deltaLine === 0 ? prevChar + deltaStart : deltaStart;
      if (line < 0 || line >= lineStarts.length) continue;
      var start = lineStarts[line] + character;
      var end = start + length;
      if (start < cursor || start > source.length) continue;
      if (end > source.length) end = source.length;
      if (start > cursor) {
        fragment.appendChild(document.createTextNode(source.slice(cursor, start)));
      }
      var text = source.slice(start, end);
      var cls = tokenClasses[kind] || "";
      if (cls && text.length > 0) {
        var span = document.createElement("span");
        span.className = cls;
        span.textContent = text;
        fragment.appendChild(span);
      } else if (text.length > 0) {
        fragment.appendChild(document.createTextNode(text));
      }
      cursor = end;
      prevLine = line;
      prevChar = character;
    }
    if (cursor < source.length) {
      fragment.appendChild(document.createTextNode(source.slice(cursor)));
    }
    highlight.replaceChildren(fragment);
    syncScroll();
  }

  function refreshHighlight() {
    if (!lspReady) return Promise.resolve();
    var seq = ++highlightSeq;
    return lspRequest("textDocument/semanticTokens/full", {
      textDocument: { uri: docUri }
    })
      .then(function (result) {
        if (seq !== highlightSeq) return;
        if (result && Array.isArray(result.data)) {
          renderHighlightTokens(result.data);
        } else {
          highlight.textContent = editor.value;
        }
      })
      .catch(function () {
        highlight.textContent = editor.value;
      });
  }

  function updateDocument() {
    if (!lspReady) return Promise.resolve();
    syncDocument(editor.value);
    return refreshHighlight();
  }

  function hideCompletion() {
    completionBox.hidden = true;
    completionBox.replaceChildren();
  }

  function hideHover() {
    hoverInfo.hidden = true;
    hoverInfo.textContent = "";
  }

  function requestHover() {
    if (!lspReady) return;
    var pos = positionAt(editor.value, editor.selectionStart);
    lspRequest("textDocument/hover", {
      textDocument: { uri: docUri },
      position: pos
    })
      .then(function (result) {
        if (result && result.contents && result.contents.value) {
          hoverInfo.textContent = result.contents.value;
          hoverInfo.hidden = false;
        } else {
          hideHover();
        }
      })
      .catch(function () {
        hideHover();
      });
  }

  function insertCompletion(label) {
    var end = editor.selectionStart;
    var start = end;
    while (start > 0 && /[A-Za-z0-9_']/.test(editor.value.charAt(start - 1))) {
      start -= 1;
    }
    editor.setRangeText(label, start, end, "end");
    hideCompletion();
    updateDocument();
    editor.focus();
  }

  function requestCompletion() {
    if (!lspReady) return;
    var pos = positionAt(editor.value, editor.selectionStart);
    lspRequest("textDocument/completion", {
      textDocument: { uri: docUri },
      position: pos
    })
      .then(function (result) {
        var items = result && result.items ? result.items : [];
        completionBox.replaceChildren();
        if (!items.length) {
          completionBox.hidden = true;
          return;
        }
        for (var i = 0; i < items.length && i < 40; i++) {
          (function (item) {
            var button = document.createElement("button");
            button.type = "button";
            button.textContent = item.label;
            button.addEventListener("click", function () {
              insertCompletion(item.label);
            });
            completionBox.appendChild(button);
          })(items[i]);
        }
        completionBox.hidden = false;
      })
      .catch(function () {
        hideCompletion();
      });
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

  function compileSource() {
    var source = encoder.encode(editor.value);
    return parseResult(readBytes(exports.neo_compile(allocBytes(source))));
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

  editor.addEventListener("input", function () {
    updateDocument();
    var ch = editor.value.charAt(editor.selectionStart - 1);
    if (/[A-Za-z0-9_'.]/.test(ch)) {
      requestCompletion();
    }
  });
  editor.addEventListener("scroll", syncScroll);
  editor.addEventListener("mouseup", requestHover);
  editor.addEventListener("keyup", function (event) {
    if (event.key === "Escape") {
      hideCompletion();
      hideHover();
    } else if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) {
      requestHover();
    }
  });
  editor.addEventListener("keydown", function (event) {
    if (event.key === "Tab") {
      event.preventDefault();
      var start = editor.selectionStart;
      var end = editor.selectionEnd;
      editor.setRangeText("    ", start, end, "end");
      updateDocument();
    } else if (event.ctrlKey && event.code === "Space") {
      event.preventDefault();
      requestCompletion();
    }
  });

  compileButton.addEventListener("click", function () {
    compileAndShow();
  });

  runButton.addEventListener("click", function () {
    var result = compileAndShow();
    if (result) runWasm(result.wasm);
  });

  formatButton.addEventListener("click", function () {
    if (!lspReady) return;
    lspRequest("textDocument/formatting", {
      textDocument: { uri: docUri },
      options: { tabSize: 4, insertSpaces: true }
    })
      .then(function (edits) {
        if (Array.isArray(edits) && edits.length > 0 && edits[0].newText) {
          editor.value = edits[0].newText;
          updateDocument();
        }
      })
      .catch(function () {
        // Leave the editor unchanged if formatting fails.
      });
  });

  exampleSelect.addEventListener("change", async function () {
    try {
      var response = await fetch(exampleSelect.value);
      if (!response.ok) throw new Error("HTTP " + response.status);
      editor.value = await response.text();
      output.textContent = "";
      status.textContent = "Loaded " + exampleSelect.value;
      setDownload(new Uint8Array(0));
      hideCompletion();
      hideHover();
      updateDocument();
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
    if (!exports.neo_lsp_new || !exports.neo_lsp_message) {
      throw new Error("Playground compiler does not expose the LSP ABI");
    }
    lspStateBytes = readBytes(exports.neo_lsp_new());
    await lspRequest("initialize", {
      processId: null,
      rootUri: null,
      capabilities: {
        textDocument: {
          synchronization: { didOpen: true, didChange: true },
          completion: { completionItem: { snippetSupport: false } },
          hover: { contentFormat: ["markdown", "plaintext"] },
          formatting: {}
        }
      }
    });
    lspNotify("initialized", {});
    lspReady = true;
    syncDocument(editor.value);
    await refreshHighlight();
    compileButton.disabled = false;
    runButton.disabled = false;
    formatButton.disabled = false;
    status.textContent = "Ready";
  } catch (err) {
    status.textContent = "Unavailable";
    output.textContent = "Could not load the Neo compiler:\n" + String(err);
  }
})();