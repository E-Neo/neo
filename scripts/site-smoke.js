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

  const sample = encode("// comment\nfn main(): IO[U32] {\n  let x = 1u32\n  IO::pure(x)\n}\n");
  const tokens = readBytes(instance.neo_tokens(allocBytes(sample)));
  if (tokens.length === 0 || tokens.length % 12 !== 0) {
    throw new Error("token table is malformed");
  }
  const tdv = new DataView(tokens.buffer, tokens.byteOffset, tokens.byteLength);
  let cursor = 0;
  let sawSemantic = false;
  for (let i = 0; i < tokens.length; i += 12) {
    const start = tdv.getUint32(i, true);
    const end = tdv.getUint32(i + 4, true);
    const kind = tdv.getUint32(i + 8, true);
    if (start !== cursor || end < start) {
      throw new Error("tokens are not lossless");
    }
    cursor = end;
    if (kind >= 10) sawSemantic = true;
  }
  if (cursor !== sample.length || !sawSemantic) {
    throw new Error("token table does not cover the source");
  }

  const expected = {
    "hello.neo": 7,
    "floats.neo": 0,
    "traits.neo": 42,
    "proof.neo": 0,
  };
  for (const name of Object.keys(expected)) {
    const source = fs.readFileSync(path.join(site, "examples", name));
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

  console.log("site-smoke: ok");
})().catch((err) => {
  console.error("site-smoke: " + String(err));
  process.exit(1);
});
