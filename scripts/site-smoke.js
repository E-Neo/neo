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
