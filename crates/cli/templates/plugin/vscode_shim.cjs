// Minimal `vscode` API shim for imported VS Code extensions running inside
// H-Agent's Node compatibility runtime. It implements enough of the language
// model / command / window / workspace surface for extension tools to load
// and run; VS Code UI, editors and webviews remain unavailable.

'use strict';

const fs = require('node:fs');
const fsp = require('node:fs/promises');
const nodePath = require('node:path');

const registry =
  globalThis.__H_AGENT_VSCODE__ ||
  (globalThis.__H_AGENT_VSCODE__ = {
    tools: new Map(),
    commands: new Map(),
    participants: new Map(),
    messages: [],
  });

class Disposable {
  constructor(callOnDispose) {
    this._callOnDispose = callOnDispose;
  }
  dispose() {
    if (typeof this._callOnDispose === 'function') {
      const fn = this._callOnDispose;
      this._callOnDispose = null;
      try {
        fn();
      } catch (error) {
        // disposal must not crash the adapter
      }
    }
  }
  static from(...items) {
    return new Disposable(() => {
      for (const item of items) {
        if (item && typeof item.dispose === 'function') item.dispose();
      }
    });
  }
}

const noopDisposable = () => new Disposable(() => {});

class EventEmitter {
  constructor() {
    this._listeners = new Set();
    this.event = (listener) => {
      this._listeners.add(listener);
      return new Disposable(() => this._listeners.delete(listener));
    };
  }
  fire(data) {
    for (const listener of [...this._listeners]) {
      try {
        listener(data);
      } catch (error) {
        // listener failure is isolated
      }
    }
  }
  dispose() {
    this._listeners.clear();
  }
}

class LanguageModelTextPart {
  constructor(value) {
    this.value = String(value ?? '');
  }
}

class LanguageModelDataPart {
  constructor(value, mimeType) {
    this.value = value;
    this.mimeType = mimeType;
  }
}

class LanguageModelPromptTsxPart {
  constructor(value) {
    this.value = value;
  }
}

class LanguageModelToolCallPart {
  constructor(callId, name, input) {
    this.callId = callId;
    this.name = name;
    this.input = input;
  }
}

class LanguageModelToolResultPart {
  constructor(callId, content) {
    this.callId = callId;
    this.content = content;
  }
}

class LanguageModelToolResult {
  constructor(content) {
    this.content = Array.isArray(content) ? content : [];
  }
}

class CancellationTokenSource {
  constructor() {
    this._emitter = new EventEmitter();
    this.token = {
      isCancellationRequested: false,
      onCancellationRequested: this._emitter.event,
    };
  }
  cancel() {
    this.token.isCancellationRequested = true;
    this._emitter.fire();
  }
  dispose() {
    this._emitter.dispose();
  }
}

const Uri = {
  file(fsPath) {
    const normalized = nodePath.resolve(String(fsPath));
    return {
      scheme: 'file',
      fsPath: normalized,
      path: normalized.replace(/\\/g, '/'),
      toString() {
        return 'file://' + this.path;
      },
      with(change) {
        return Uri.file(change.path || this.fsPath);
      },
    };
  },
  parse(value) {
    const text = String(value || '');
    if (text.startsWith('file://')) {
      return Uri.file(decodeURIComponent(text.slice('file://'.length)));
    }
    return { scheme: 'file', fsPath: text, path: text.replace(/\\/g, '/'), toString: () => text };
  },
  joinPath(base, ...segments) {
    return Uri.file(nodePath.join(base && base.fsPath ? base.fsPath : String(base || ''), ...segments));
  },
  from(components) {
    const p = components && (components.path || components.fsPath);
    return p ? Uri.file(p) : Uri.parse('');
  },
};

function createOutputChannel(name) {
  return {
    name,
    append() {},
    appendLine() {},
    replace() {},
    clear() {},
    show() {},
    hide() {},
    dispose() {},
  };
}

const window = {
  async showInformationMessage(message, ...items) {
    registry.messages.push({ level: 'info', message: String(message) });
    return undefined;
  },
  async showWarningMessage(message) {
    registry.messages.push({ level: 'warning', message: String(message) });
    return undefined;
  },
  async showErrorMessage(message) {
    registry.messages.push({ level: 'error', message: String(message) });
    return undefined;
  },
  async showQuickPick() {
    return undefined;
  },
  async showInputBox() {
    return undefined;
  },
  createOutputChannel,
  createStatusBarItem() {
    return { text: '', tooltip: '', command: '', show() {}, hide() {}, dispose() {} };
  },
  async withProgress(_options, task) {
    return task(
      { report() {} },
      { isCancellationRequested: false, onCancellationRequested: noopDisposable() },
    );
  },
  setStatusBarMessage() {
    return noopDisposable();
  },
  async showTextDocument() {
    return undefined;
  },
  createWebviewPanel() {
    return {
      webview: {
        html: '',
        options: {},
        async postMessage() {
          return true;
        },
        onDidReceiveMessage: () => noopDisposable(),
      },
      onDidDispose: () => noopDisposable(),
      dispose() {},
    };
  },
  createTreeView() {
    return { onDidChangeSelection: () => noopDisposable(), onDidCollapseElement: () => noopDisposable(), onDidExpandElement: () => noopDisposable(), reveal: async () => {}, dispose() {} };
  },
  registerWebviewViewProvider: () => noopDisposable(),
  registerTreeDataProvider: () => noopDisposable(),
  activeTextEditor: undefined,
  visibleTextEditors: [],
};

const commands = {
  registerCommand(id, callback) {
    registry.commands.set(id, callback);
    return new Disposable(() => {
      if (registry.commands.get(id) === callback) registry.commands.delete(id);
    });
  },
  async executeCommand(id, ...args) {
    const callback = registry.commands.get(id);
    if (!callback) throw new Error(`command not found: ${id}`);
    return callback(...args);
  },
  async getCommands() {
    return [...registry.commands.keys()];
  },
};

const lm = {
  registerTool(name, tool) {
    registry.tools.set(name, tool);
    return new Disposable(() => {
      if (registry.tools.get(name) === tool) registry.tools.delete(name);
    });
  },
  unregisterTool(name) {
    registry.tools.delete(name);
  },
  tools: [],
  async selectChatModels() {
    return [];
  },
  registerMcpServerDefinitionProvider() {
    return noopDisposable();
  },
  registerToolInvocationResultProvider() {
    return noopDisposable();
  },
  async invokeTool(name, options) {
    const tool = registry.tools.get(name);
    if (!tool) throw new Error(`VS Code tool not registered: ${name}`);
    const token = { isCancellationRequested: false, onCancellationRequested: noopDisposable() };
    if (typeof tool.invoke === 'function') return tool.invoke(options, token);
    if (typeof tool === 'function') return tool(options, token);
    return undefined;
  },
};

const chat = {
  createChatParticipant(id, handler) {
    registry.participants.set(id, handler);
    return new Disposable(() => {
      if (registry.participants.get(id) === handler) registry.participants.delete(id);
    });
  },
  registerChatParticipantDetectionProvider: () => noopDisposable(),
  registerChatSessionContentProvider: () => noopDisposable(),
  registerChatSessionItemProvider: () => noopDisposable(),
};

const workspace = {
  workspaceFolders: [],
  name: undefined,
  rootPath: '',
  textDocuments: [],
  fs: {
    async readFile(uri) {
      return new Uint8Array(await fsp.readFile(uri.fsPath || uri.path || String(uri)));
    },
    async writeFile(uri, data) {
      await fsp.writeFile(uri.fsPath || uri.path || String(uri), Buffer.from(data));
    },
    async stat(uri) {
      const stats = await fsp.stat(uri.fsPath || uri.path || String(uri));
      return {
        type: stats.isDirectory() ? 2 : 1,
        ctime: stats.ctimeMs,
        mtime: stats.mtimeMs,
        size: stats.size,
      };
    },
    async readDirectory(uri) {
      const dir = uri.fsPath || uri.path || String(uri);
      return (await fsp.readdir(dir, { withFileTypes: true })).map((entry) => [
        entry.name,
        entry.isDirectory() ? 2 : 1,
      ]);
    },
    async createDirectory(uri) {
      await fsp.mkdir(uri.fsPath || uri.path || String(uri), { recursive: true });
    },
  },
  getConfiguration() {
    return {
      get(_key, defaultValue) {
        return defaultValue;
      },
      has() {
        return false;
      },
      inspect() {
        return undefined;
      },
      async update() {
        return undefined;
      },
    };
  },
  onDidChangeConfiguration: () => noopDisposable(),
  onDidChangeWorkspaceFolders: () => noopDisposable(),
  async openTextDocument(uri) {
    const file = typeof uri === 'string' ? uri : uri.fsPath || uri.path;
    const text = await fsp.readFile(file, 'utf8');
    return { uri: Uri.file(file), getText: () => text, fileName: file, lineCount: text.split('\n').length };
  },
  asRelativePath(value) {
    return String(value);
  },
  async findFiles() {
    return [];
  },
};

const authentication = {
  async getSession() {
    return undefined;
  },
  onDidChangeSessions: () => noopDisposable(),
  registerAuthenticationProvider: () => noopDisposable(),
};

const env = {
  appName: 'Visual Studio Code',
  appRoot: '',
  language: 'zh-cn',
  machineId: 'h-agent',
  sessionId: 'h-agent',
  uriScheme: 'vscode',
  uiKind: 1,
  clipboard: {
    async readText() {
      return '';
    },
    async writeText() {},
  },
  async openExternal() {
    return false;
  },
};

const extensions = {
  getExtension() {
    return undefined;
  },
  all: [],
  onDidChange: () => noopDisposable(),
};

const languages = {
  registerCompletionItemProvider: () => noopDisposable(),
  registerHoverProvider: () => noopDisposable(),
  registerCodeActionsProvider: () => noopDisposable(),
  registerDiagnosticCollection() {
    return { set() {}, delete() {}, clear() {}, dispose() {} };
  },
  createDiagnosticCollection() {
    return { set() {}, delete() {}, clear() {}, dispose() {} };
  },
  match: () => 0,
};

const l10n = {
  t(message, ...args) {
    if (typeof message === 'string') return message;
    if (message && typeof message.message === 'string') {
      return args.length ? message.message.replace(/\{(\d+)\}/g, (_, index) => String(args[Number(index)] ?? '')) : message.message;
    }
    return '';
  },
  bundle: undefined,
  uri: undefined,
};

const moduleExports = {
  Disposable,
  EventEmitter,
  CancellationTokenSource,
  Uri,
  lm,
  commands,
  chat,
  window,
  workspace,
  authentication,
  env,
  extensions,
  languages,
  l10n,
  version: '1.100.0',
  LanguageModelTextPart,
  LanguageModelDataPart,
  LanguageModelPromptTsxPart,
  LanguageModelToolCallPart,
  LanguageModelToolResultPart,
  LanguageModelToolResult,
  LanguageModelError: class LanguageModelError extends Error {},
};

// Utility helpers some extensions import at top level.
moduleExports.ProgressLocation = { SourceControl: 1, Window: 10, Notification: 15 };
moduleExports.StatusBarAlignment = { Left: 1, Right: 2 };
moduleExports.FileType = { Unknown: 0, File: 1, Directory: 2, SymbolicLink: 64 };
moduleExports.ConfigurationTarget = { Global: 1, Workspace: 2, WorkspaceFolder: 3 };
moduleExports.ExtensionMode = { Production: 1, Development: 2, Test: 3 };
moduleExports.UIKind = { Desktop: 1, Web: 2 };
moduleExports.LogLevel = { Off: 0, Trace: 1, Debug: 2, Info: 3, Warning: 4, Error: 5 };
moduleExports.fs = workspace.fs;
moduleExports._registry = registry;
moduleExports._fs = fs;

module.exports = new Proxy(moduleExports, {
  get(target, prop, receiver) {
    if (prop in target) return Reflect.get(target, prop, receiver);
    if (typeof prop === 'symbol' || prop === 'then' || prop === '__esModule') return undefined;
    // Unknown host APIs degrade to a lazy no-op namespace/function so an
    // extension can finish activating instead of crashing on import.
    const fallback = function () {
      return noopDisposable();
    };
    return fallback;
  },
});