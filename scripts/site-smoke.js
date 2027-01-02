"use strict";

const fs = require("fs");
const path = require("path");

const root = path.resolve(__dirname, "..");
const site = path.join(root, "target", "site");
const wasmPath = path.join(site, "neo.wasm");

function encode(text) {
  return new TextEncoder().encode(text);
}

(async () => {
  const moduleBytes = fs.readFileSync(wasmPath);
  const module = await WebAssembly.compile(moduleBytes);
  if (WebAssembly.Module.imports(module).length !== 0) {
    throw new Error("compiler module must have no imports");
  }
  const instance = (await WebAssembly.instantiate(module, {})).exports;
  if (instance.neo_abi_version() !== 1) {
    throw new Error("unexpected ABI version");
  }

  function allocBytes(bytes) {
    const ptr = instance.neo_alloc(Math.max(1, bytes.length));
    new Uint8Array(instance.memory.buffer, ptr, bytes.length).set(bytes);
    const desc = instance.neo_alloc(12);
    const dv = new DataView(instance.memory.buffer);
    dv.setUint32(desc, ptr, true);
    dv.setUint32(desc + 4, 0, true);
    dv.setUint32(desc + 8, bytes.length, true);
    return desc;
  }

  function readBytes(desc) {
    const dv = new DataView(instance.memory.buffer);
    const ptr = dv.getUint32(desc, true);
    const len = dv.getUint32(desc + 8, true);
    return new Uint8Array(instance.memory.buffer, ptr, len).slice();
  }

  function parseResult(bytes) {
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const status = dv.getUint32(0, true);
    const dlen = dv.getUint32(4, true);
    const wlen = dv.getUint32(8, true);
    return {
      status,
      diagnostic: new TextDecoder().decode(bytes.subarray(12, 12 + dlen)),
      wasm: bytes.slice(12 + dlen, 12 + dlen + wlen),
    };
  }

  function checkTokens(source, label, requireSemantic) {
    const bytes = source instanceof Uint8Array ? source : encode(source);
    let tokens;
    try {
      tokens = readBytes(instance.neo_tokens(allocBytes(bytes)));
    } catch (err) {
      throw new Error(label + ": tokenization failed: " + String(err));
    }
    if (tokens.length % 12 !== 0) {
      throw new Error(label + ": token table length is not a multiple of 12");
    }
    if (bytes.length > 0 && tokens.length === 0) {
      throw new Error(label + ": nonempty source produced no tokens");
    }
    if (bytes.length === 0 && tokens.length !== 0) {
      throw new Error(label + ": empty source produced tokens");
    }
    const tdv = new DataView(tokens.buffer, tokens.byteOffset, tokens.byteLength);
    let cursor = 0;
    let sawSemantic = false;
    for (let i = 0; i < tokens.length; i += 12) {
      const start = tdv.getUint32(i, true);
      const end = tdv.getUint32(i + 4, true);
      const kind = tdv.getUint32(i + 8, true);
      if (start !== cursor) {
        throw new Error(label + ": token starts at " + start + ", expected " + cursor);
      }
      if (end <= start) {
        throw new Error(label + ": token span is empty or reversed at " + start);
      }
      if (end > bytes.length) {
        throw new Error(label + ": token end " + end + " exceeds source length " + bytes.length);
      }
      if (kind > 18) {
        throw new Error(label + ": token category " + kind + " is outside the ABI range");
      }
      cursor = end;
      if (kind >= 10) sawSemantic = true;
    }
    if (cursor !== bytes.length) {
      throw new Error(
        label + ": tokens cover " + cursor + " of " + bytes.length + " source bytes"
      );
    }
    if (requireSemantic && !sawSemantic) {
      throw new Error(label + ": valid source produced no semantic token categories");
    }
  }

  function collectNeo(dir, out) {
    if (!fs.existsSync(dir)) return;
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) collectNeo(full, out);
      else if (entry.isFile() && entry.name.endsWith(".neo")) out.push(full);
    }
  }

  const sample = "// comment\nfn main(): IO[U32] {\n  let x = 1u32\n  IO::pure(x)\n}\n";
  checkTokens(sample, "sample.neo", true);

  const expected = {
    "hello.neo": 7,
    "floats.neo": 0,
    "traits.neo": 42,
    "proof.neo": 0,
  };
  for (const name of Object.keys(expected)) {
    const sourceBytes = fs.readFileSync(path.join(site, "examples", name));
    checkTokens(sourceBytes, name, true);
    const source = encode(sourceBytes.toString("utf8"));
    const result = parseResult(readBytes(instance.neo_compile(allocBytes(source))));
    if (result.status !== 0) {
      throw new Error(name + " failed to compile:\n" + result.diagnostic);
    }
    const outModule = await WebAssembly.compile(result.wasm);
    if (WebAssembly.Module.imports(outModule).length !== 0) {
      throw new Error(name + " web output has imports");
    }
    const out = await WebAssembly.instantiate(outModule, {});
    const code = out.exports.neo_run ? out.exports.neo_run() : -1;
    if (code !== expected[name]) {
      throw new Error(name + " exited " + code + ", expected " + expected[name]);
    }
  }

  const bad = encode("fn main(): IO[U32] { IO::pure(nope) }\n");
  const badResult = parseResult(readBytes(instance.neo_compile(allocBytes(bad))));
  if (badResult.status !== 1 || !badResult.diagnostic.includes("unknown name `nope`")) {
    throw new Error("bad source did not return a diagnostic");
  }

  if (typeof instance.neo_lsp_new !== "function" || typeof instance.neo_lsp_message !== "function") {
    throw new Error("web compiler does not export the LSP ABI");
  }

  let lspState = readBytes(instance.neo_lsp_new());
  let lspId = 1;
  function lspCall(message) {
    const stateDesc = allocBytes(lspState);
    const messageDesc = allocBytes(encode(JSON.stringify(message)));
    const envelope = readBytes(instance.neo_lsp_message(stateDesc, messageDesc));
    const dv = new DataView(envelope.buffer, envelope.byteOffset, envelope.byteLength);
    const stateLen = dv.getUint32(0, true);
    const outLen = dv.getUint32(4, true);
    lspState = envelope.slice(8, 8 + stateLen);
    const outText = new TextDecoder().decode(
      envelope.subarray(8 + stateLen, 8 + stateLen + outLen)
    );
    return outText ? outText.split("\n").filter(Boolean).map((line) => JSON.parse(line)) : [];
  }
  function lspRequest(method, params) {
    const id = lspId++;
    const outputs = lspCall({ jsonrpc: "2.0", id, method, params });
    const response = outputs.find((message) => message.id === id);
    if (!response) throw new Error("missing LSP response for " + method);
    if (response.error) throw new Error(method + ": " + response.error.message);
    return { result: response.result, outputs };
  }
  function lspNotify(method, params) {
    return lspCall({ jsonrpc: "2.0", method, params });
  }
  function uriPosition(text, offset) {
    const before = text.slice(0, offset);
    const lines = before.split("\n");
    return { line: lines.length - 1, character: lines[lines.length - 1].length };
  }

  const init = lspRequest("initialize", {
    processId: null,
    rootUri: null,
    capabilities: {},
  }).result;
  const capabilities = init && init.capabilities ? init.capabilities : {};
  if (!capabilities.semanticTokensProvider || capabilities.semanticTokensProvider.full !== true) {
    throw new Error("LSP did not advertise full semantic tokens");
  }
  if (!capabilities.documentFormattingProvider || !capabilities.hoverProvider || !capabilities.completionProvider) {
    throw new Error("LSP did not advertise formatting, hover, or completion");
  }
  lspNotify("initialized", {});

  const docUri = "file:///playground/main.neo";
  const invalidSource = "fn main(): IO[U32] { IO::pure(nope) }\n";
  const invalidOutputs = lspNotify("textDocument/didOpen", {
    textDocument: { uri: docUri, languageId: "neo", version: 1, text: invalidSource },
  });
  const invalidDiag = invalidOutputs.find((message) => message.method === "textDocument/publishDiagnostics");
  if (!invalidDiag || invalidDiag.params.uri !== docUri || invalidDiag.params.diagnostics.length === 0) {
    throw new Error("LSP did not publish diagnostics for invalid source");
  }
  if (!invalidDiag.params.diagnostics.some((diag) => diag.message.includes("unknown name `nope`"))) {
    throw new Error("LSP diagnostic did not mention the unknown name");
  }

  const validSource = "fn alpha(): U32 { 7u32 }\nfn main(): IO[U32] { IO::pure(alpha()) }\n";
  const changeOutputs = lspNotify("textDocument/didChange", {
    textDocument: { uri: docUri, version: 2 },
    contentChanges: [{ text: validSource }],
  });
  const validDiag = changeOutputs.find((message) => message.method === "textDocument/publishDiagnostics");
  if (!validDiag || validDiag.params.diagnostics.length !== 0) {
    throw new Error("valid source produced LSP diagnostics: " + JSON.stringify(validDiag));
  }
  const tokensResult = lspRequest("textDocument/semanticTokens/full", {
    textDocument: { uri: docUri },
  }).result;
  if (!tokensResult || !Array.isArray(tokensResult.data) || tokensResult.data.length === 0 || tokensResult.data.length % 5 !== 0) {
    throw new Error("LSP semantic token data is malformed");
  }
  const tokenTypes = new Set();
  for (let i = 0; i < tokensResult.data.length; i += 5) tokenTypes.add(tokensResult.data[i + 3]);
  if (!tokenTypes.has(2) || !tokenTypes.has(12)) {
    throw new Error("LSP semantic tokens are missing keyword or function categories");
  }

  const unformatted = "fn main(): IO[U32] {\nIO::pure(7u32)\n}\n";
  lspNotify("textDocument/didChange", {
    textDocument: { uri: docUri, version: 3 },
    contentChanges: [{ text: unformatted }],
  });
  const formatted = lspRequest("textDocument/formatting", {
    textDocument: { uri: docUri },
    options: { tabSize: 4, insertSpaces: true },
  }).result;
  if (!Array.isArray(formatted) || formatted.length !== 1 || !formatted[0].newText.includes("fn main(): IO[U32] { IO::pure(7u32) }")) {
    throw new Error("LSP formatting did not return the canonical indent");
  }

  const completionSource = "// \ud83d\ude00\nfn alpha(): U32 { 7u32 }\nfn main(): IO[U32] { IO::pure(al) }\n";
  lspNotify("textDocument/didChange", {
    textDocument: { uri: docUri, version: 4 },
    contentChanges: [{ text: completionSource }],
  });
  const completionOffset = completionSource.lastIndexOf("al");
  const completionResult = lspRequest("textDocument/completion", {
    textDocument: { uri: docUri },
    position: uriPosition(completionSource, completionOffset + 2),
  }).result;
  if (!completionResult || !completionResult.items.some((item) => item.label === "alpha")) {
    throw new Error("LSP completion did not offer alpha");
  }

  const hoverResult = lspRequest("textDocument/hover", {
    textDocument: { uri: docUri },
    position: uriPosition(completionSource, completionSource.indexOf("alpha") + 1),
  }).result;
  if (!hoverResult || !hoverResult.contents || !hoverResult.contents.value.includes("alpha")) {
    throw new Error("LSP hover did not describe alpha");
  }

  const shutdown = lspRequest("shutdown", null).result;
  if (shutdown !== null) throw new Error("LSP shutdown result was not null");
  lspNotify("exit", null);

  const sources = [];
  collectNeo(path.join(root, "src", "tests", "corpus"), sources);
  collectNeo(path.join(site, "examples"), sources);
  for (const file of sources.sort()) {
    checkTokens(fs.readFileSync(file), path.relative(root, file), false);
  }

  const fixedMalformed = [
    "",
    "fn broken( { \"unterminated",
    "\r\n\t  // no newline at eof",
    "\x00\xff\xfe\x80 caf\xc3\xa9",
    "\"escaped\\\"\" b\"\\x00\xff\" 1.5e-999f64 :: => <= >= != @",
    "fn main(): IO[U32] { IO::pure(7u32) }\n".repeat(200),
  ];
  for (let i = 0; i < fixedMalformed.length; i++) {
    checkTokens(fixedMalformed[i], "fixed-malformed-" + i, false);
  }

  let state = 0x12345678;
  function nextByte() {
    state ^= (state << 13) >>> 0;
    state ^= state >>> 17;
    state ^= (state << 5) >>> 0;
    return state & 0xff;
  }
  for (let i = 0; i < 64; i++) {
    const bytes = new Uint8Array((i * 17 + 3) % 97);
    for (let j = 0; j < bytes.length; j++) bytes[j] = nextByte();
    checkTokens(bytes, "random-" + i, false);
  }

  console.log("site-smoke: ok (" + sources.length + " source files checked)");
})().catch((err) => {
  console.error("site-smoke: " + String(err && err.stack ? err.stack : err));
  process.exit(1);
});
