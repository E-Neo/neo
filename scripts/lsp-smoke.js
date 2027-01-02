"use strict";

const path = require("path");
const { spawn } = require("child_process");

const root = path.resolve(__dirname, "..");
const compiler = process.env.COMPILER || path.join(root, "target", "neo-selfhosted.wasm");

function frame(message) {
  const bytes = Buffer.from(JSON.stringify(message), "utf8");
  return Buffer.concat([
    Buffer.from("Content-Length: " + bytes.length + "\r\n\r\n", "ascii"),
    bytes,
  ]);
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function run() {
  const child = spawn(
    "wasmtime",
    ["--dir", root, compiler, "lsp", "--stdio"],
    { cwd: root, stdio: ["pipe", "pipe", "pipe"] }
  );

  let buffer = Buffer.alloc(0);
  const messages = [];
  const waiters = [];
  let stderr = "";
  let protocolError = null;

  function dispatch(message) {
    messages.push(message);
    for (let i = 0; i < waiters.length; i++) {
      const waiter = waiters[i];
      if (waiter.predicate(message)) {
        waiters.splice(i, 1);
        clearTimeout(waiter.timer);
        waiter.resolve(message);
        return;
      }
    }
  }

  function consume() {
    while (true) {
      const headerEnd = buffer.indexOf("\r\n\r\n");
      if (headerEnd < 0) return;
      const header = buffer.subarray(0, headerEnd).toString("ascii");
      const match = /(?:^|\r\n)Content-Length:\s*(\d+)/i.exec(header);
      if (!match) {
        protocolError = "missing Content-Length in: " + header;
        return;
      }
      const length = Number.parseInt(match[1], 10);
      const bodyStart = headerEnd + 4;
      if (buffer.length < bodyStart + length) return;
      const body = buffer.subarray(bodyStart, bodyStart + length).toString("utf8");
      buffer = buffer.subarray(bodyStart + length);
      try {
        dispatch(JSON.parse(body));
      } catch (err) {
        protocolError = "invalid JSON frame: " + body;
        return;
      }
    }
  }

  child.stdout.on("data", (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    consume();
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString("utf8");
  });

  let exited = null;
  const exitPromise = new Promise((resolve) => {
    child.on("exit", (code, signal) => {
      exited = { code, signal };
      resolve(exited);
    });
  });

  async function send(message, split) {
    const bytes = frame(message);
    if (!split) {
      child.stdin.write(bytes);
      return;
    }
    const middle = Math.floor(bytes.length / 2);
    child.stdin.write(bytes.subarray(0, middle));
    await sleep(20);
    child.stdin.write(bytes.subarray(middle));
  }

  function waitFor(predicate, label, timeoutMs = 10000) {
    const existing = messages.find(predicate);
    if (existing) return Promise.resolve(existing);
    return new Promise((resolve, reject) => {
      const waiter = {
        predicate,
        resolve,
        timer: setTimeout(() => {
          const index = waiters.indexOf(waiter);
          if (index >= 0) waiters.splice(index, 1);
          reject(new Error("timed out waiting for " + label + "; stderr=" + stderr));
        }, timeoutMs),
      };
      waiters.push(waiter);
    });
  }

  let nextId = 1;
  async function request(method, params, split) {
    const id = nextId++;
    await send({ jsonrpc: "2.0", id, method, params }, split);
    const response = await waitFor(
      (message) => message.id === id,
      "response to " + method
    );
    if (response.error) {
      throw new Error(method + ": " + response.error.message);
    }
    return response;
  }

  async function notify(method, params, split) {
    await send({ jsonrpc: "2.0", method, params }, split);
  }

  const docUri = "file:///tmp/lsp-smoke.neo";

  try {
    const init = await request("initialize", {
      processId: null,
      rootUri: null,
      capabilities: {},
    });
    const caps = (init.result && init.result.capabilities) || {};
    if (!caps.semanticTokensProvider || caps.semanticTokensProvider.full !== true) {
      throw new Error("initialize did not advertise semantic tokens");
    }
    if (!caps.documentFormattingProvider || !caps.hoverProvider || !caps.completionProvider) {
      throw new Error("initialize did not advertise formatting/hover/completion");
    }
    await notify("initialized", {});

    await notify("textDocument/didOpen", {
      textDocument: {
        uri: docUri,
        languageId: "neo",
        version: 1,
        text: "fn main(): IO[U32] { IO::pure(nope) }\n",
      },
    });
    const invalidDiag = await waitFor(
      (message) =>
        message.method === "textDocument/publishDiagnostics" &&
        message.params &&
        message.params.uri === docUri,
      "diagnostics for invalid source"
    );
    if (
      !invalidDiag.params.diagnostics.some((diag) =>
        diag.message.includes("unknown name")
      )
    ) {
      throw new Error("invalid source did not report the unknown name");
    }

    const validSource = "fn alpha(): U32 { 7u32 }\nfn main(): IO[U32] { IO::pure(alpha()) }\n";
    messages.length = 0;
    await notify(
      "textDocument/didChange",
      {
        textDocument: { uri: docUri, version: 2 },
        contentChanges: [{ text: validSource }],
      },
      true
    );
    const validDiag = await waitFor(
      (message) =>
        message.method === "textDocument/publishDiagnostics" &&
        message.params &&
        message.params.uri === docUri,
      "diagnostics for valid source"
    );
    if (validDiag.params.diagnostics.length !== 0) {
      throw new Error("valid source produced diagnostics: " + JSON.stringify(validDiag));
    }

    const tokens = await request(
      "textDocument/semanticTokens/full",
      { textDocument: { uri: docUri } },
      true
    );
    if (!tokens.result || !Array.isArray(tokens.result.data) || tokens.result.data.length % 5 !== 0) {
      throw new Error("semantic tokens result is malformed");
    }
    if (tokens.result.data.length === 0) {
      throw new Error("semantic tokens result is empty");
    }

    const unformatted = "fn main(): IO[U32] {\nIO::pure(7u32)\n}\n";
    await notify("textDocument/didChange", {
      textDocument: { uri: docUri, version: 3 },
      contentChanges: [{ text: unformatted }],
    });
    await waitFor(
      (message) =>
        message.method === "textDocument/publishDiagnostics" &&
        message.params &&
        message.params.uri === docUri,
      "diagnostics after unformatted source"
    );
    const formatting = await request("textDocument/formatting", {
      textDocument: { uri: docUri },
      options: { tabSize: 4, insertSpaces: true },
    });
    if (
      !Array.isArray(formatting.result) ||
      formatting.result.length !== 1 ||
      !formatting.result[0].newText.includes("fn main(): IO[U32] { IO::pure(7u32) }")
    ) {
      throw new Error("formatting returned an unexpected edit");
    }

    const completionSource = "// \ud83d\ude00\nfn alpha(): U32 { 7u32 }\nfn main(): IO[U32] { IO::pure(al) }\n";
    await notify("textDocument/didChange", {
      textDocument: { uri: docUri, version: 4 },
      contentChanges: [{ text: completionSource }],
    });
    await waitFor(
      (message) =>
        message.method === "textDocument/publishDiagnostics" &&
        message.params &&
        message.params.uri === docUri &&
        message.params.diagnostics.length === 0,
      "diagnostics for completion source"
    );
    const offset = completionSource.lastIndexOf("al") + 2;
    const before = completionSource.slice(0, offset).split("\n");
    const position = {
      line: before.length - 1,
      character: before[before.length - 1].length,
    };
    const completion = await request("textDocument/completion", {
      textDocument: { uri: docUri },
      position,
    });
    if (!completion.result || !completion.result.items.some((item) => item.label === "alpha")) {
      throw new Error("completion did not include alpha");
    }

    const hoverOffset = completionSource.indexOf("alpha") + 1;
    const hoverBefore = completionSource.slice(0, hoverOffset).split("\n");
    const hover = await request("textDocument/hover", {
      textDocument: { uri: docUri },
      position: {
        line: hoverBefore.length - 1,
        character: hoverBefore[hoverBefore.length - 1].length,
      },
    });
    if (
      !hover.result ||
      !hover.result.contents ||
      !hover.result.contents.value.includes("alpha")
    ) {
      throw new Error("hover did not describe alpha");
    }

    const unknownId = nextId++;
    await send({
      jsonrpc: "2.0",
      id: unknownId,
      method: "workspace/unknownRequest",
      params: {},
    });
    const unknown = await waitFor(
      (message) => message.id === unknownId,
      "unknown request response"
    );
    if (!unknown.error || unknown.error.code !== -32601) {
      throw new Error("unknown request did not return MethodNotFound");
    }

    const shutdown = await request("shutdown", null);
    if (shutdown.result !== null) {
      throw new Error("shutdown did not return null");
    }
    await notify("exit", null);
    child.stdin.end();

    const result = await Promise.race([
      exitPromise,
      sleep(10000).then(() => null),
    ]);
    if (!result) {
      throw new Error("LSP server did not exit after exit notification");
    }
    if (result.code !== 0) {
      throw new Error(
        "LSP server exited " + result.code + "; stderr=" + stderr
      );
    }
    if (protocolError) throw new Error(protocolError);
    if (buffer.length !== 0) {
      throw new Error("LSP stdout had trailing non-frame bytes: " + buffer.toString("utf8"));
    }
    if (stderr.trim() !== "") {
      throw new Error("LSP server wrote unexpected stderr: " + stderr);
    }
    console.log("lsp-smoke: ok");
  } catch (err) {
    child.kill("SIGKILL");
    throw err;
  }
}

run().catch((err) => {
  console.error("lsp-smoke: " + String(err && err.stack ? err.stack : err));
  process.exit(1);
});
