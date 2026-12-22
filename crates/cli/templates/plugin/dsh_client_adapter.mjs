// H-Agent native client adapter for an imported DSH web client bundle.
//
// Loaded as a native ES module through `contributes.client.entry`. The original
// DSH client bundle is served next to this file as `./h-agent-dsh-bundle.js` and
// follows DSH's lazy-CJS module-loader format (`window.__ModuleLoader__.load`).
// This adapter emulates the Cordis/DSH client surface third-party UI plugins
// use (slots, locale, effects, stores, React/jsx-runtime) and maps common DSH
// slots onto H-Agent's native slots. Everything is unregistered on unload.

const DSH_PACKAGE_NAME = __HA_DSH_PACKAGE_NAME__;
const DSH_BUNDLE_MODE = __HA_DSH_BUNDLE_MODE__;

const H_AGENT_SLOTS = new Set([
  'settings.section',
  'page',
  'sidebar.top',
  'sidebar.footer',
  'composer.left',
  'composer.right',
  'composer.overlay',
  'plugins.item',
  'tool.call.toolview',
  'conversation.user.text',
  'conversation.input.model.options',
  'sidebar.right.pane.tab',
  'sidebar.right.pane.title',
  'sidebar.right.tab.document',
]);

const DIRECT_DSH_SLOTS = {
  'conversation.input.left': 'composer.left',
  'conversation.input.right': 'composer.right',
  'conversation.session.header.actions': 'composer.right',
  'conversation.session.header.views.actions': 'composer.right',
  'conversation.input.activity': 'composer.right',
  'sidebar.brand.mark': 'sidebar.top',
  'sidebar.brand.name': 'sidebar.top',
  'sidebar.toggle.badge': 'sidebar.top',
  'shell.leading': 'sidebar.top',
  'sidebar.footer.action': 'sidebar.footer',
  'sidebar.settings': 'sidebar.footer',
  'shell.overlay': 'composer.overlay',
  'plugins.detail.actions': 'plugins.item',
  'plugins.detail.badge': 'plugins.item',
  'plugins.detail.section': 'plugins.item',
};

// DSH shell/owner slots: registered by DSH's own chrome (sidebar, panel frames,
// settings modal) and only meaningful to the upstream package's internal
// renderSlot tree. They stay in the local registry so those components still
// render, but are not gaps in the H-Agent slot map and are reported separately
// from unmappedSlots.
const STRUCTURAL_DSH_SLOTS = new Set([
  'sidebar',
  'sidebar.panel.icon',
  'sidebar.panel.trailing',
  'sidebar.panellist.trailing',
  'main.panel',
  'root',
  'settings.trigger',
  'settings.header',
  'settings.action',
  'settings.close',
  'settings.section.view',
]);

const BASE_THEME_CSS = `
:root {
  --dsw-alias-label-primary: var(--text-primary, var(--color-text, #1f2328));
  --dsw-alias-label-secondary: var(--text-secondary, var(--color-text-secondary, #57606a));
  --dsw-alias-label-tertiary: var(--text-tertiary, #6e7781);
  --dsw-alias-label-caption: var(--text-tertiary, #6e7781);
  --dsw-alias-label-primary-inverted: #ffffff;
  --dsw-alias-interactive-bg-hover: rgba(127, 127, 127, 0.12);
  --dsw-alias-border-l3: rgba(127, 127, 127, 0.28);
  --dsw-alias-button-elevated-fill: var(--surface, #ffffff);
  --dsw-alias-button-floating-hover: rgba(127, 127, 127, 0.1);
  --dsw-radius-sm: 6px;
  --dsw-radius-md: 8px;
  --dsw-radius-lg: 12px;
  --ds-transition-duration: 0.15s;
  --ds-transition-duration-slow: 0.22s;
  --ds-ease-in-out: cubic-bezier(0.4, 0, 0.2, 1);
  --ds-font-family-code: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  --dsh-windows-titlebar-height: 40px;
}
@media (prefers-color-scheme: dark) {
  :root {
    --dsw-alias-label-primary: var(--text-primary, #e6edf3);
    --dsw-alias-label-secondary: var(--text-secondary, #9aa4ae);
    --dsw-alias-label-tertiary: var(--text-tertiary, #7d8590);
    --dsw-alias-button-elevated-fill: var(--surface, #22272e);
    --dsw-alias-label-primary-inverted: #1f2328;
  }
}
[data-dsh-client-root] { color: var(--dsw-alias-label-primary); }
.dsh-shim-switch {
  position: relative;
  display: inline-flex;
  align-items: center;
  flex: none;
  width: 36px;
  height: 20px;
  padding: 0;
  border: 0;
  border-radius: 999px;
  background: rgba(127, 127, 127, 0.35);
  cursor: pointer;
  transition: background-color 0.15s ease;
}
.dsh-shim-switch:disabled { opacity: 0.55; cursor: default; }
.dsh-shim-switch.dsh-shim-switch-on { background: var(--accent, var(--dsw-alias-label-primary, #2563eb)); }
.dsh-shim-switch-thumb {
  width: 16px;
  height: 16px;
  border-radius: 999px;
  background: #fff;
  transform: translateX(2px);
  transition: transform 0.15s ease;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.25);
}
.dsh-shim-switch.dsh-shim-switch-on .dsh-shim-switch-thumb { transform: translateX(18px); }
.dsh-shim-switch.dsh-shim-checkbox { width: 18px; height: 18px; border-radius: 4px; }
.dsh-shim-switch.dsh-shim-checkbox .dsh-shim-switch-thumb { width: 10px; height: 10px; border-radius: 2px; transform: translateX(4px); }
.dsh-shim-switch.dsh-shim-checkbox.dsh-shim-switch-on .dsh-shim-switch-thumb { transform: translateX(4px); }
.dsh-shim-input {
  box-sizing: border-box;
  min-width: 0;
  padding: 6px 10px;
  border: 1px solid var(--border, rgba(127, 127, 127, 0.35));
  border-radius: 8px;
  background: var(--bg, transparent);
  color: inherit;
  font: inherit;
  outline: none;
}
.dsh-shim-input:focus { border-color: var(--accent, var(--dsw-alias-label-primary, #2563eb)); }
.dsh-shim-segmented {
  display: inline-flex;
  gap: 2px;
  padding: 2px;
  border: 1px solid var(--border, rgba(127, 127, 127, 0.25));
  border-radius: 8px;
}
.dsh-shim-segmented-tab {
  padding: 4px 10px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 12px;
  cursor: pointer;
}
.dsh-shim-segmented-tab-active { background: var(--accent, var(--dsw-alias-label-primary, #2563eb)); color: #fff; }
.dsh-shim-dot { display: inline-block; flex: none; border-radius: 999px; background: rgba(127, 127, 127, 0.45); }
.dsh-shim-dot[data-state='ongoing'], .dsh-shim-dot[data-state='active'], .dsh-shim-dot[data-state='running'] {
  background: var(--accent, var(--dsw-alias-label-primary, #2563eb));
  animation: dsh-shim-pulse 1.4s ease-in-out infinite;
}
.dsh-shim-dot[data-state='error'], .dsh-shim-dot[data-state='failed'] { background: #dc2626; }
@keyframes dsh-shim-pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.45; } }
.dsh-shim-terminal {
  margin: 8px 0;
  padding: 10px 12px;
  max-height: 240px;
  overflow: auto;
  border-radius: 8px;
  background: #111827;
  color: #e5e7eb;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 12px;
  line-height: 1.5;
  white-space: pre-wrap;
  word-break: break-all;
}
.dsh-shim-terminal-command { color: #93c5fd; margin-bottom: 4px; }
.dsh-shim-detail { margin: 8px 0; font-size: 13px; }
.dsh-shim-detail-title { margin: 0 0 6px; font-size: 14px; }
.dsh-shim-detail-markdown {
  margin: 0;
  padding: 10px 12px;
  max-height: 320px;
  overflow: auto;
  border: 1px solid var(--border, rgba(127, 127, 127, 0.25));
  border-radius: 8px;
  background: rgba(127, 127, 127, 0.06);
  font: inherit;
  font-size: 12px;
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-word;
}
.dsh-shim-detail-error { display: flex; gap: 8px; align-items: center; color: #dc2626; }
.dsh-shim-toast {
  position: fixed;
  left: 50%;
  bottom: 24px;
  z-index: 10000;
  display: inline-flex;
  gap: 8px;
  align-items: center;
  padding: 8px 14px;
  border-radius: 10px;
  background: rgba(17, 24, 39, 0.92);
  color: #f9fafb;
  font-size: 13px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
  transform: translateX(-50%);
}
.dsh-shim-modal-backdrop {
  position: fixed;
  inset: 0;
  z-index: 9000;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  background: rgba(0, 0, 0, 0.45);
}
.dsh-shim-modal {
  display: flex;
  flex-direction: column;
  width: min(560px, 100%);
  max-height: min(80vh, 720px);
  overflow: hidden;
  border: 1px solid var(--border, rgba(127, 127, 127, 0.3));
  border-radius: 12px;
  background: var(--bg, var(--surface, #fff));
  color: inherit;
  box-shadow: 0 20px 60px rgba(0, 0, 0, 0.3);
}
.dsh-shim-modal-head { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 12px 16px; border-bottom: 1px solid var(--border, rgba(127, 127, 127, 0.2)); }
.dsh-shim-modal-title { margin: 0; font-size: 15px; }
.dsh-shim-modal-close { border: 0; background: transparent; color: inherit; font-size: 20px; line-height: 1; cursor: pointer; }
.dsh-shim-modal-body { padding: 14px 16px; overflow: auto; font-size: 13px; }
.dsh-shim-modal-foot { display: flex; justify-content: flex-end; gap: 8px; padding: 10px 16px; border-top: 1px solid var(--border, rgba(127, 127, 127, 0.2)); }
.dsh-shim-menu-wrap { position: relative; display: inline-flex; align-items: center; }
.dsh-shim-menu {
  position: absolute;
  top: calc(100% + 4px);
  left: 0;
  z-index: 9500;
  min-width: 180px;
  padding: 4px;
  border: 1px solid var(--border, rgba(127, 127, 127, 0.3));
  border-radius: 10px;
  background: var(--bg, var(--surface, #fff));
  color: inherit;
  box-shadow: 0 12px 32px rgba(0, 0, 0, 0.2);
}
.dsh-shim-menu-end { left: auto; right: 0; }
.dsh-shim-menu-item {
  display: flex;
  gap: 8px;
  align-items: center;
  width: 100%;
  padding: 7px 10px;
  border: 0;
  border-radius: 7px;
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}
.dsh-shim-menu-item:hover:not(:disabled) { background: rgba(127, 127, 127, 0.12); }
.dsh-shim-menu-item:disabled { opacity: 0.5; cursor: default; }
.dsh-shim-connection { padding: 4px 10px; border: 1px solid #dc2626; border-radius: 999px; background: transparent; color: #dc2626; font-size: 12px; cursor: pointer; }
.dsh-shim-kbd-group { display: inline-flex; gap: 4px; }
.dsh-shim-kbd { padding: 1px 5px; border: 1px solid var(--border, rgba(127, 127, 127, 0.35)); border-radius: 4px; font-size: 11px; font-family: inherit; }
.dsh-shim-icon { display: inline-flex; flex: none; align-items: center; justify-content: center; line-height: 0; vertical-align: middle; color: currentColor; }
.dsh-shim-icon svg { display: block; }
.dsh-shim-icon-spin svg { animation: dsh-shim-spin 1s linear infinite; }
@keyframes dsh-shim-spin { to { transform: rotate(360deg); } }
.dsh-shim-tooltip { display: inline-flex; }
.dsh-shim-tooltip-label { cursor: help; text-decoration: underline dotted; text-underline-offset: 2px; }
`;

export async function activate(haCtx) {
  const React = haCtx.React;
  const Fragment = (React && React.Fragment) || Symbol.for('react.fragment');
  const pluginInfo = haCtx.plugin || {};
  const warn = (...args) => {
    try {
      console.warn('[dsh-client]', ...args);
    } catch {
      // console unavailable
    }
  };
  const cleanups = [];
  let disposed = false;
  // Rules registered through ctx.uiConversation.userText.register(...): they
  // tokenize plain user text before DSH components render individual nodes.
  const userTextRules = [];

  // Shared overlay layer stack for this adapter instance: primitives hooks and
  // our shim Modal both register here so Escape/closeTopModal target the top
  // overlay and `isBehindModal` can tell when a trigger sits behind it.
  const modalStack = [];
  const focusElement = (target) => {
    const node = target && typeof target === 'object' && 'current' in target ? target.current : target;
    if (!node || typeof node.focus !== 'function') return;
    try {
      node.focus({ preventScroll: true });
    } catch {
      try {
        node.focus();
      } catch {
        // focus is best-effort
      }
    }
  };
  function useModalLayerImpl(ref, active, onClose) {
    const onCloseRef = React.useRef(onClose);
    onCloseRef.current = onClose;
    React.useEffect(() => {
      if (!active || typeof document === 'undefined') return undefined;
      const element = ref && typeof ref === 'object' && 'current' in ref ? ref.current : ref;
      const entry = {
        element: element || null,
        onClose: (event) => {
          const callback = onCloseRef.current;
          if (typeof callback === 'function') callback(event);
        },
      };
      modalStack.push(entry);
      const previous = document.activeElement;
      if (entry.element && typeof entry.element.focus === 'function') focusElement(entry.element);
      const onKeyDown = (event) => {
        if (!event || event.key !== 'Escape') return;
        if (modalStack[modalStack.length - 1] !== entry) return;
        event.stopPropagation();
        entry.onClose(event);
      };
      document.addEventListener('keydown', onKeyDown, true);
      return () => {
        document.removeEventListener('keydown', onKeyDown, true);
        const index = modalStack.lastIndexOf(entry);
        if (index >= 0) modalStack.splice(index, 1);
        if (previous && typeof previous.focus === 'function') {
          try {
            previous.focus({ preventScroll: true });
          } catch {
            // element may have been detached
          }
        }
      };
    }, [active, ref]);
  }
  function closeTopModalImpl() {
    const entry = modalStack[modalStack.length - 1];
    if (!entry || typeof entry.onClose !== 'function') return false;
    entry.onClose();
    return true;
  }
  function isBehindModalImpl(target) {
    if (modalStack.length === 0) return false;
    const top = modalStack[modalStack.length - 1];
    const element = top && top.element;
    if (!element || !target) return false;
    if (element === target) return false;
    if (typeof element.contains === 'function' && element.contains(target)) return false;
    return true;
  }
  function useDismissOnOutsidePointerImpl(ref, active, onDismiss, ...others) {
    const dismissRef = React.useRef(onDismiss);
    dismissRef.current = onDismiss;
    React.useEffect(() => {
      if (!active || typeof document === 'undefined') return undefined;
      const refs = [ref, ...others];
      const eventName =
        typeof window !== 'undefined' && typeof window.PointerEvent === 'function'
          ? 'pointerdown'
          : 'mousedown';
      const onPointerDown = (event) => {
        const target = event && event.target;
        for (const item of refs) {
          const node = item && typeof item === 'object' && 'current' in item ? item.current : item;
          if (node && typeof node.contains === 'function' && node.contains(target)) return;
        }
        const callback = dismissRef.current;
        if (typeof callback === 'function') callback(event);
      };
      document.addEventListener(eventName, onPointerDown, true);
      return () => document.removeEventListener(eventName, onPointerDown, true);
    }, [active, ref]);
  }
  function writeClipboardImpl(value) {
    const text = value === undefined || value === null ? '' : String(value);
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
        return navigator.clipboard.writeText(text).then(
          () => true,
          () => copyWithTextarea(text),
        );
      }
    } catch {
      // fall back to the selection-based copy below
    }
    return Promise.resolve(copyWithTextarea(text));
  }
  function copyWithTextarea(text) {
    try {
      if (typeof document === 'undefined') return false;
      const area = document.createElement('textarea');
      area.value = text;
      area.setAttribute('readonly', '');
      area.style.position = 'fixed';
      area.style.left = '-9999px';
      area.style.opacity = '0';
      (document.body || document.documentElement).appendChild(area);
      area.select();
      const ok = typeof document.execCommand === 'function' && document.execCommand('copy');
      area.remove();
      return !!ok;
    } catch {
      return false;
    }
  }

  const diagnostics = {
    package: DSH_PACKAGE_NAME,
    plugin: pluginInfo.id || DSH_PACKAGE_NAME,
    unmappedSlots: [],
    structuralSlots: [],
    missingModules: [],
    inertServices: [],
    inertServiceCalls: [],
    errors: [],
  };
  const unmappedSlots = new Set();
  const structuralSlots = new Set();
  const missingModules = new Set();
  const inertServices = new Set();
  const inertServiceCalls = new Set();

  // ---- JSX runtime ------------------------------------------------
  function jsx(type, props, key) {
    const config = props ? { ...props } : {};
    if (key !== undefined) config.key = key;
    const children = config.children;
    delete config.children;
    return React.createElement(type === Fragment ? React.Fragment || Fragment : type, config, children);
  }
  const jsxRuntime = {
    Fragment,
    jsx,
    jsxs: jsx,
    jsxDEV: jsx,
    createElement: React.createElement,
  };

  // ---- react-dom / store / slots module shims ---------------------
  function createSnapshotStore(initial) {
    let state = initial;
    const listeners = new Set();
    return {
      getSnapshot: () => state,
      get: () => state,
      set(next) {
        const value = typeof next === 'function' ? next(state) : next;
        if (Object.is(value, state)) return;
        state = value;
        for (const listener of [...listeners]) {
          try {
            listener(state);
          } catch {
            // a broken listener must not break others
          }
        }
      },
      update(next) {
        this.set(next);
      },
      subscribe(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    };
  }

  function defineStore(definition) {
    const def = definition && typeof definition === 'object' ? definition : {};
    const actionDefs = def.actions && typeof def.actions === 'object' ? def.actions : {};
    function create() {
      let state = typeof def.init === 'function' ? def.init() : def.init && typeof def.init === 'object' ? { ...def.init } : {};
      const listeners = new Set();
      const actions = {};
      for (const [name, action] of Object.entries(actionDefs)) {
        if (typeof action !== 'function') continue;
        actions[name] = (...args) => {
          const draft = state && typeof state === 'object' ? { ...state } : state;
          const result = action(draft, ...args);
          state = result !== undefined ? result : draft;
          for (const listener of [...listeners]) {
            try {
              listener(state);
            } catch {
              // one broken listener must not block the rest
            }
          }
          return result;
        };
      }
      return {
        getSnapshot: () => state,
        get: () => state,
        subscribe(listener) {
          listeners.add(listener);
          return () => listeners.delete(listener);
        },
        actions,
      };
    }
    return { create };
  }

  const storeModule = {
    createSnapshotStore,
    createStore: createSnapshotStore,
    observable: createSnapshotStore,
    createObservable: createSnapshotStore,
    defineStore,
  };

  function resolveSlotLabel(value, locale) {
    if (typeof value === 'string') return value;
    if (typeof value === 'function') {
      try {
        const resolved = value(locale);
        if (resolved !== undefined && resolved !== null) return String(resolved);
      } catch {
        return undefined;
      }
    }
    if (value && typeof value === 'object') {
      const lang = String(locale || localeService.getLocale() || 'zh').toLowerCase();
      const direct = lang.startsWith('zh') ? value.zh || value['zh-CN'] : value.en || value['en-US'];
      return direct || value.zh || value.en || value.default || value.label || undefined;
    }
    return undefined;
  }

  const slotsModule = {
    resolveSlotLabel,
    slotLabel: resolveSlotLabel,
    createSlotId: (value) => String(value ?? ''),
  };

  // Primitives/UI-kit package shim: render known layout primitives sensibly
  // and make unknown icon/label exports harmless React components.
  const primitivesModule = (() => {
    const cache = new Map();
    const passThrough = new Set(['Popover', 'HoverCard', 'Suspense', 'ErrorBoundary']);
    const nullComponents = new Set(['Dropdown', 'Toaster', 'Select', 'Combobox']);
    // Named DSH icon/artwork exports render as compact inline SVGs so icon-only
    // buttons keep their affordance in H-Agent. Unknown Icon* exports still get
    // a neutral glyph instead of collapsing to nothing.
    const iconDefs = {
      __fallback: { paths: ['M12 4l7 8-7 8-7-8z'] },
      IconChevronDownOutlineRegular: { paths: ['M6 9l6 6 6-6'] },
      IconChevronDownOutlineMedium: { paths: ['M6 9l6 6 6-6'] },
      IconChevronUpOutlineRegular: { paths: ['M6 15l6-6 6 6'] },
      IconChevronLeftOutlineMedium: { paths: ['M15 18l-6-6 6-6'] },
      IconChevronLeftOutlineRegular: { paths: ['M15 18l-6-6 6-6'] },
      IconChevronRightOutlineRegular: { paths: ['M9 6l6 6-6 6'] },
      IconCheckOutlineRegular: { paths: ['M5 12.5l4.5 4.5L19 7'] },
      IconCheckCircleFillRegular: {
        paths: ['M21 12a9 9 0 11-18 0 9 9 0 0118 0', 'M8 12.5l2.8 2.8L16.5 9.5'],
      },
      IconCloseOutlineRegular: { paths: ['M6 6l12 12', 'M18 6L6 18'] },
      IconCloseOutlineMedium: { paths: ['M6 6l12 12', 'M18 6L6 18'] },
      IconDownloadOutlineRegular: { paths: ['M12 4v11', 'M7 11l5 5 5-5', 'M5 20h14'] },
      IconInfoOutlineRegular: {
        paths: ['M21 12a9 9 0 11-18 0 9 9 0 0118 0', 'M12 11v5', 'M12 7.5v.5'],
      },
      IconLoadingOutlineRegular: { spin: true, paths: ['M21 12a9 9 0 11-3-6.7'] },
      IconPlusOutlineRegular: { paths: ['M12 5v14', 'M5 12h14'] },
      IconRefreshOutlineRegular: { paths: ['M20 11a8 8 0 10-2.3 5.7', 'M20 4v7h-7'] },
      IconTrashOutlineRegular: {
        paths: ['M4 7h16', 'M9 7V4h6v3', 'M6 7l1 13h10l1-13', 'M10 11v6', 'M14 11v6'],
      },
      IconWarningOutlineRegular: { paths: ['M12 3l9.5 17h-19z', 'M12 9v5', 'M12 17.5v.5'] },
      IconAppsAddOutlineRegular: {
        paths: ['M4 4h6v6H4z', 'M14 4h6v6h-6z', 'M4 14h6v6H4z', 'M17 14v6', 'M14 17h6'],
      },
      IconArchiveOutlineMedium: { paths: ['M3 5h18v4H3z', 'M5 9v11h14V9', 'M10 13h4'] },
      IconAgentPresetOutlineMedium: {
        paths: ['M12 3l1.8 4.2L18 9l-4.2 1.8L12 15l-1.8-4.2L6 9l4.2-1.8z', 'M19 15l.8 1.8L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-1.2z'],
      },
      IconDataOutlineMedium: {
        paths: [
          'M4 6c0-1.7 3.6-3 8-3s8 1.3 8 3-3.6 3-8 3-8-1.3-8-3z',
          'M4 6v6c0 1.7 3.6 3 8 3s8-1.3 8-3V6',
          'M4 12v6c0 1.7 3.6 3 8 3s8-1.3 8-3v-6',
        ],
      },
      IconNewChatOutlineRegular: { paths: ['M4 5h16v12H8l-4 4z', 'M12 8v6', 'M9 11h6'] },
      IconNewChatOutlineMedium: { paths: ['M4 5h16v12H8l-4 4z', 'M12 8v6', 'M9 11h6'] },
      IconPanelLeftOutlineRegular: { paths: ['M4 5h16v14H4z', 'M9 5v14'] },
      IconPinFillRegular: {
        fill: true,
        paths: ['M9 3h6l-1 6 4 3v2h-5v7l-1 2-1-2v-7H6v-2l4-3z'],
      },
      IconPluginPinwheelOutlineRegular: {
        paths: [
          'M12 12c1-4 4-5 6-4-1 3-3 4-6 4z',
          'M12 12c4 1 5 4 4 6-3-1-4-3-4-6z',
          'M12 12c-1 4-4 5-6 4 1-3 3-4 6-4z',
          'M12 12c-4-1-5-4-4-6 3 1 4 3 4 6z',
        ],
      },
      IconRemoteConnectionOutlineMedium: { paths: ['M4 5h16v11H4z', 'M9 20h6', 'M12 16v4'] },
      IconSettingsOutlineMedium: {
        paths: [
          'M12 8a4 4 0 100 8 4 4 0 000-8z',
          'M12 3v3', 'M12 18v3', 'M3 12h3', 'M18 12h3',
          'M5.6 5.6l2.1 2.1', 'M16.3 16.3l2.1 2.1', 'M18.4 5.6l-2.1 2.1', 'M7.7 16.3l-2.1 2.1',
        ],
      },
      IconUserOutlineMedium: { paths: ['M12 12a4 4 0 100-8 4 4 0 000 8z', 'M4 21c0-4 3.6-7 8-7s8 3 8 7'] },
      IconSearchOutlineRegular: { paths: ['M11 4a7 7 0 100 14 7 7 0 000-14z', 'M16.5 16.5L21 21'] },
      PluginArtworkDefault: { paths: ['M12 3l2.2 4.8L19 10l-4.8 2.2L12 17l-2.2-4.8L5 10l4.8-2.2z'] },
      PluginArtworkLoop: { paths: ['M20 11a8 8 0 10-2.3 5.7', 'M20 4v7h-7', 'M4 13a8 8 0 002.3-5.7', 'M4 20v-7h7'] },
      PluginArtworkSearch: { paths: ['M11 4a7 7 0 100 14 7 7 0 000-14z', 'M16.5 16.5L21 21'] },
      PluginArtworkSubagent: {
        paths: ['M7 8a3 3 0 100 6 3 3 0 000-6z', 'M17 10a3 3 0 100 6 3 3 0 000-6z', 'M10 11h4'],
      },
      PluginArtworkTerminal: { paths: ['M4 5h16v14H4z', 'M7 9l3 2.5L7 14', 'M12 14h5'] },
      FishLogo: { paths: ['M3 12c4-4 9-5 14-2 2-1 3-2 4-4 0 3-1 5-3 6 2 1 3 3 3 6-1-2-2-3-4-4-5 3-10 2-14-2z', 'M7 11h.5'] },
    };
    const makeComponent = (name) => {
      const iconDef = iconDefs[name] || (/^Icon/.test(name) ? iconDefs.__fallback : null);
      if (iconDef) {
        const IconComponent = function DshShimIcon(props) {
          const p = props || {};
          const size = Number(p.size) || (/^PluginArtwork/.test(name) || name === 'FishLogo' ? 28 : 16);
          return React.createElement(
            'span',
            {
              className: ['dsh-shim-icon', iconDef.spin ? 'dsh-shim-icon-spin' : '', p.className || ''].filter(Boolean).join(' '),
              'aria-hidden': p['aria-label'] ? undefined : 'true',
              role: p['aria-label'] ? 'img' : undefined,
              'aria-label': p['aria-label'],
              style: p.style,
            },
            React.createElement(
              'svg',
              {
                width: size,
                height: size,
                viewBox: '0 0 24 24',
                fill: iconDef.fill ? 'currentColor' : 'none',
                stroke: iconDef.fill ? 'none' : 'currentColor',
                strokeWidth: iconDef.fill ? undefined : 1.8,
                strokeLinecap: 'round',
                strokeLinejoin: 'round',
                focusable: 'false',
              },
              (iconDef.paths || []).map((d, index) => React.createElement('path', { key: index, d })),
            ),
          );
        };
        IconComponent.displayName = name;
        return IconComponent;
      }
      const Component = function DshShimComponent(props) {
        const p = props || {};
        if (passThrough.has(name)) return p.children === undefined ? null : p.children;
        if (nullComponents.has(name)) return null;
        if (name === 'Tag' || name === 'Badge' || name === 'Chip' || name === 'Label') {
          return React.createElement('span', { className: 'dsh-shim-badge' }, p.children);
        }
        if (name === 'Button' || name === 'IconButton' || name === 'IconButtonRegular') {
          return React.createElement(
            'button',
            { type: p.type || 'button', className: p.className, disabled: p.disabled, title: p.label || p.title, onClick: p.onClick },
            p.children,
          );
        }
        if (name === 'Switch' || name === 'Checkbox') {
          return React.createElement(
            'button',
            {
              type: 'button',
              role: name === 'Switch' ? 'switch' : 'checkbox',
              'aria-checked': !!p.checked,
              'aria-label': p.label || p['aria-label'] || undefined,
              disabled: !!p.disabled,
              className: [
                'dsh-shim-switch',
                name === 'Checkbox' ? 'dsh-shim-checkbox' : '',
                p.checked ? 'dsh-shim-switch-on' : '',
                p.className || '',
              ]
                .filter(Boolean)
                .join(' '),
              onClick: () => {
                if (!p.disabled && typeof p.onChange === 'function') p.onChange(!p.checked);
              },
            },
            React.createElement('span', { className: 'dsh-shim-switch-thumb', 'aria-hidden': 'true' }),
          );
        }
        return p.children === undefined ? null : p.children;
      };
      Component.displayName = name;
      return Component;
    };
    const fn = (name, impl) => {
      const value = function DshShimFunction(...args) {
        return impl ? impl(...args) : undefined;
      };
      value.displayName = name;
      return value;
    };
    const impl = {
      useModalLayer: useModalLayerImpl,
      useDismissOnOutsidePointer: useDismissOnOutsidePointerImpl,
      focusWithoutRing: (target) => focusElement(target),
      writeClipboard: writeClipboardImpl,
      isDarwinDesktop: fn('isDarwinDesktop', () => false),
      isWindowsDesktop: fn('isWindowsDesktop', () => false),
      isBehindModal: isBehindModalImpl,
      pointerModality: fn('pointerModality', () => 'pointer'),
      closeTopModal: closeTopModalImpl,
      cx: (...parts) => parts.filter(Boolean).join(' '),
      clsx: (...parts) => parts.filter(Boolean).join(' '),
      useDetailDocumentLabels: (labels) => ({
        title: '详情',
        loading: '加载中…',
        retry: '重试',
        copy: '复制',
        copied: '已复制',
        ...(labels && typeof labels === 'object' ? labels : {}),
      }),
      detailDocumentState: (state) =>
        state && typeof state === 'object' && typeof state.status === 'string' ? state : { status: 'loading' },
      StateDot: function DshShimStateDot(props) {
        const p = props || {};
        const size = Number(p.size) || 8;
        return React.createElement('span', {
          className: 'dsh-shim-dot',
          'data-state': String(p.state || 'idle'),
          'aria-hidden': 'true',
          style: { width: `${size}px`, height: `${size}px` },
        });
      },
      ShortcutKeys: function DshShimShortcutKeys(props) {
        const keys = Array.isArray(props && props.keys) ? props.keys : [];
        return React.createElement(
          'span',
          { className: 'dsh-shim-kbd-group' },
          keys.map((key, index) =>
            React.createElement('kbd', { key: `${index}-${String(key)}`, className: 'dsh-shim-kbd' }, String(key)),
          ),
        );
      },
      Input: function DshShimInput(props) {
        const p = props || {};
        const attrs = {
          type: p.type || 'text',
          className: ['dsh-shim-input', p.className || ''].filter(Boolean).join(' '),
          placeholder: p.placeholder,
          disabled: !!p.disabled,
          readOnly: !!p.readOnly,
          onChange: p.onChange,
          onFocus: p.onFocus,
          onBlur: p.onBlur,
          onKeyDown: p.onKeyDown,
          onCompositionStart: p.onCompositionStart,
          onCompositionEnd: p.onCompositionEnd,
          'aria-label': p['aria-label'],
          'aria-invalid': p['aria-invalid'],
          'aria-describedby': p['aria-describedby'],
          id: p.id,
          name: p.name,
          autoFocus: p.autoFocus,
          spellCheck: p.spellCheck,
          style: p.style,
        };
        if (p.value !== undefined) attrs.value = p.value === null ? '' : p.value;
        return React.createElement('input', attrs);
      },
      SegmentedTabs: function DshShimSegmentedTabs(props) {
        const p = props || {};
        const items = Array.isArray(p.items) ? p.items : [];
        return React.createElement(
          'div',
          {
            className: ['dsh-shim-segmented', p.className || ''].filter(Boolean).join(' '),
            role: 'tablist',
            'aria-label': p.label,
          },
          items.map((item) =>
            React.createElement(
              'button',
              {
                key: String(item.value ?? item.id ?? item.label ?? ''),
                type: 'button',
                role: 'tab',
                id: item.id,
                'aria-selected': String(item.value === p.value),
                'aria-controls': item.panelId,
                className: [
                  'dsh-shim-segmented-tab',
                  item.value === p.value ? 'dsh-shim-segmented-tab-active' : '',
                ]
                  .filter(Boolean)
                  .join(' '),
                onClick: () => {
                  if (typeof p.onChange === 'function') p.onChange(item.value);
                },
              },
              item.label ?? String(item.value ?? ''),
            ),
          ),
        );
      },
      TerminalBlock: function DshShimTerminalBlock(props) {
        const p = props || {};
        const lines = String(p.output ?? '').split(/\r?\n/);
        const max = Number(p.maxLines) || 0;
        const shown = max > 0 && lines.length > max ? lines.slice(-max) : lines;
        return React.createElement(
          'pre',
          {
            className: ['dsh-shim-terminal', p.className || ''].filter(Boolean).join(' '),
            'data-running': p.running ? '1' : '0',
          },
          p.command ? React.createElement('div', { className: 'dsh-shim-terminal-command' }, `$ ${String(p.command)}`) : null,
          shown.length > 0 && !(shown.length === 1 && shown[0] === '')
            ? React.createElement('div', null, shown.join('\n'))
            : null,
        );
      },
      DetailDocument: function DshShimDetailDocument(props) {
        const p = props || {};
        const state = p.state || { status: 'loading' };
        const labels = p.labels && typeof p.labels === 'object' ? p.labels : {};
        const label = (key, fallback) => (typeof labels[key] === 'string' && labels[key] !== '' ? labels[key] : fallback);
        if (state.status === 'loading') {
          return React.createElement('div', { className: 'dsh-shim-detail dsh-shim-detail-loading' }, label('loading', '加载中…'));
        }
        if (state.status === 'error') {
          return React.createElement(
            'div',
            { className: 'dsh-shim-detail dsh-shim-detail-error', role: 'alert' },
            String(state.message || label('error', '加载失败')),
            typeof p.onRetry === 'function'
              ? React.createElement('button', { type: 'button', className: 'dsh-shim-button', onClick: p.onRetry }, label('retry', '重试'))
              : null,
          );
        }
        const markdown = state.markdown;
        if (typeof markdown !== 'string' || markdown === '') return null;
        return React.createElement(
          'div',
          { className: 'dsh-shim-detail' },
          label('title', '') !== '' ? React.createElement('h4', { className: 'dsh-shim-detail-title' }, label('title', '')) : null,
          React.createElement('pre', { className: 'dsh-shim-detail-markdown' }, markdown),
        );
      },
      ConnectionIndicator: function DshShimConnectionIndicator(props) {
        const p = props || {};
        const raw = p.state;
        const state = typeof raw === 'string' ? raw : raw && typeof raw === 'object' ? String(raw.status || raw.state || '') : '';
        if (state === '' || state === 'connected' || state === 'online' || state === 'ok') return null;
        const disconnected = /disconnect|offline|error|restart|fail/i.test(state);
        const label = disconnected
          ? p.disconnectedLabel || p.reconnectActionLabel || '连接异常'
          : p.connectingLabel || '重新连接中';
        return React.createElement(
          'button',
          {
            type: 'button',
            className: 'dsh-shim-connection',
            'data-state': state,
            title: p.reconnectActionLabel || label,
            onClick: typeof p.onReconnect === 'function' ? p.onReconnect : undefined,
          },
          label,
        );
      },
      Toast: function DshShimToast(props) {
        const p = props || {};
        React.useEffect(() => {
          if (typeof p.onDone !== 'function') return undefined;
          const hold = Number(p.holdMs);
          const timer = setTimeout(() => p.onDone(), Number.isFinite(hold) && hold > 0 ? hold : 4000);
          return () => clearTimeout(timer);
        }, [p.text, p.holdMs, p.onDone]);
        if (p.text === undefined || p.text === null) return null;
        return React.createElement(
          'div',
          { className: 'dsh-shim-toast', role: 'status' },
          p.icon || null,
          React.createElement('span', null, String(p.text)),
        );
      },
      Tooltip: function DshShimTooltip(props) {
        const p = props || {};
        if (p.disabled) return p.children === undefined ? null : p.children;
        const label = p.label === undefined || p.label === null ? '' : String(p.label);
        const keys = Array.isArray(p.shortcutKeys)
          ? p.shortcutKeys.filter((key) => key !== undefined && key !== null && key !== '').map(String).join('+')
          : '';
        const title = [label, keys].filter(Boolean).join(' · ');
        if (!title) return p.children === undefined ? null : p.children;
        if (React.isValidElement && React.isValidElement(p.children)) {
          const existing = p.children.props && p.children.props.title;
          if (existing) return p.children;
          try {
            return React.cloneElement(p.children, { title });
          } catch {
            // fall through to a wrapper
          }
        }
        return React.createElement(
          'span',
          { className: ['dsh-shim-tooltip', 'dsh-shim-tooltip-label', p.className || ''].filter(Boolean).join(' '), title },
          p.children,
        );
      },
      Portal: function DshShimPortal(props) {
        const p = props || {};
        return React.createElement(
          'div',
          {
            className: 'dsh-shim-portal',
            style: { display: 'contents' },
            onKeyDownCapture: p.onKeyDownCapture,
            onKeyDown: p.onKeyDown,
            onClick: p.onClick,
          },
          p.children,
        );
      },
      Modal: function DshShimModal(props) {
        const p = props || {};
        const open = p.open !== false;
        const panelRef = React.useRef(null);
        useModalLayerImpl(panelRef, open, p.onClose);
        if (!open) return null;
        return React.createElement(
          'div',
          {
            className: 'dsh-shim-modal-backdrop',
            role: 'presentation',
            onMouseDown: (event) => {
              if (event.target === event.currentTarget && typeof p.onClose === 'function') p.onClose();
            },
          },
          React.createElement(
            'div',
            {
              ref: panelRef,
              tabIndex: -1,
              className: ['dsh-shim-modal', p.className || ''].filter(Boolean).join(' '),
              role: 'dialog',
              'aria-modal': 'true',
              'aria-label': p.title ? String(p.title) : undefined,
            },
            p.title || p.closeLabel
              ? React.createElement(
                  'div',
                  { className: 'dsh-shim-modal-head' },
                  p.title ? React.createElement('h3', { className: 'dsh-shim-modal-title' }, p.title) : null,
                  p.closeLabel
                    ? React.createElement(
                        'button',
                        {
                          type: 'button',
                          className: 'dsh-shim-modal-close',
                          'aria-label': String(p.closeLabel),
                          onClick: p.onClose,
                        },
                        '×',
                      )
                    : null,
                )
              : null,
            React.createElement(
              'div',
              { className: ['dsh-shim-modal-body', p.contentClassName || ''].filter(Boolean).join(' ') },
              p.children,
            ),
            p.footer ? React.createElement('div', { className: 'dsh-shim-modal-foot' }, p.footer) : null,
          ),
        );
      },
      Menu: function DshShimMenu(props) {
        const p = props || {};
        if (!p.open && p.anchor === undefined) return null;
        return React.createElement(
          'div',
          { className: 'dsh-shim-menu-wrap' },
          p.anchor === undefined ? null : p.anchor,
          p.open
            ? React.createElement(
                'div',
                {
                  role: 'menu',
                  className: ['dsh-shim-menu', p.align === 'end' ? 'dsh-shim-menu-end' : '', p.listClassName || '']
                    .filter(Boolean)
                    .join(' '),
                  onKeyDown: (event) => {
                    if (event.key === 'Escape' && typeof p.onClose === 'function') p.onClose();
                  },
                },
                p.children,
              )
            : null,
        );
      },
      MenuItemButton: function DshShimMenuItemButton(props) {
        const p = props || {};
        return React.createElement(
          'button',
          {
            type: 'button',
            role: 'menuitem',
            className: ['dsh-shim-menu-item', p.className || ''].filter(Boolean).join(' '),
            disabled: !!p.disabled,
            onClick: () => {
              if (!p.disabled && typeof p.onSelect === 'function') p.onSelect();
            },
          },
          p.icon || null,
          p.children === undefined ? null : p.children,
        );
      },
    };
    return new Proxy(impl, {
      get(target, property) {
        if (typeof property !== 'string') return undefined;
        if (property in target) return target[property];
        if (property === '__esModule') return true;
        if (property === 'default') return primitivesProxy;
        if (!cache.has(property)) {
          const capitalized = /^[A-Z]/.test(property);
          if (capitalized) {
            cache.set(property, makeComponent(property));
          } else {
            cache.set(property, fn(property));
          }
        }
        return cache.get(property);
      },
    });
  })();
  let primitivesProxy;
  primitivesProxy = primitivesModule;

  const reactDomModule = {
    createPortal: (children) => children,
    flushSync: (fn) => fn(),
    findDOMNode: () => null,
  };

  const slotsService = {
    entriesOfSlot(key) {
      return entriesOf(key).map((record) => ({ options: record.options, component: record.component }));
    },
    subscribe(key, listener) {
      if (!listeners.has(key)) listeners.set(key, new Set());
      listeners.get(key).add(listener);
      return () => {
        const set = listeners.get(key);
        if (set) set.delete(listener);
      };
    },
    entries(key) {
      return entriesOf(key).map((record) => ({ options: record.options, module: record.module || null }));
    },
    getVersion(key) {
      return slotVersions.get(String(key)) || 0;
    },
    registerFactory(options, component) {
      return registerSlot(options, component);
    },
    provideRoot() {
      return () => {};
    },
    renderSlot(key, ownerProps, options) {
      return renderSlotEntries(key, ownerProps || {}, options || {});
    },
    renderSlotChain(key, ownerProps, options) {
      return renderSlotEntries(key, ownerProps || {}, options || {});
    },
    has(key) {
      return entriesOf(key).length > 0;
    },
  };

  // ---- locale -----------------------------------------------------
  const localeDictionaries = new Map();
  const localeListeners = new Set();
  let localeRevision = 0;
  function notifyLocale() {
    localeRevision += 1;
    for (const listener of [...localeListeners]) {
      try {
        listener();
      } catch {
        // ignore listener errors
      }
    }
  }
  function interpolate(template, params) {
    if (!params || typeof template !== 'string') return template;
    return template.replace(/\{(\w+)\}/g, (match, key) =>
      params[key] === undefined || params[key] === null ? match : String(params[key]),
    );
  }
  const localeService = {
    register(namespace, dictionaries) {
      const ns = String(namespace || '').trim();
      if (!ns) return () => {};
      const record = { dictionaries: dictionaries && typeof dictionaries === 'object' ? dictionaries : {} };
      localeDictionaries.set(ns, record);
      let haDispose = null;
      try {
        if (haCtx.locale && typeof haCtx.locale.register === 'function') {
          const zh = record.dictionaries.zh || {};
          const en = record.dictionaries.en || zh;
          haDispose = haCtx.locale.register(ns, { zh, en });
        }
      } catch (error) {
        diagnostics.errors.push(`locale.register ${ns}: ${error && error.message ? error.message : error}`);
      }
      notifyLocale();
      let active = true;
      return () => {
        if (!active) return;
        active = false;
        if (localeDictionaries.get(ns) === record) localeDictionaries.delete(ns);
        if (typeof haDispose === 'function') {
          try {
            haDispose();
          } catch {
            // ignore
          }
        }
        notifyLocale();
      };
    },
    bind(namespace) {
      const ns = String(namespace || '').trim();
      const bound = function boundLocale(key, params) {
        return localeService.t(ns, key, params);
      };
      bound.t = bound;
      bound.namespace = ns;
      return bound;
    },
    getSnapshot() {
      return { locale: localeService.getLocale(), revision: localeRevision };
    },
    resolveText(value) {
      if (value === undefined || value === null) return '';
      if (typeof value === 'string') return value;
      if (typeof value === 'object') {
        const lang = String(localeService.getLocale() || 'zh').toLowerCase();
        const direct = lang.startsWith('zh')
          ? value.zh || value['zh-CN'] || value['zh-Hans']
          : value.en || value['en-US'] || value['en-GB'];
        const chosen = direct !== undefined ? direct : value.default !== undefined ? value.default : value.text;
        if (chosen !== undefined && chosen !== null) return interpolate(String(chosen), value.params);
      }
      return String(value);
    },
    t(namespace, key, params) {
      const ns = String(namespace || '').trim();
      const record = localeDictionaries.get(ns);
      let raw;
      try {
        if (haCtx.locale && typeof haCtx.locale.t === 'function') {
          const value = haCtx.locale.t(ns, key, params);
          if (value !== undefined && value !== key) raw = value;
        }
      } catch {
        // fall through to local dictionaries
      }
      if (raw === undefined) {
        const lang = localeService.getLocale();
        const dict = record && record.dictionaries ? record.dictionaries : {};
        const table = String(lang).toLowerCase().startsWith('zh')
          ? dict.zh || dict.en
          : dict.en || dict.zh;
        raw = (table && table[key]) ?? (dict.zh && dict.zh[key]) ?? (dict.en && dict.en[key]) ?? key;
      }
      return interpolate(raw, params);
    },
    getLocale() {
      try {
        if (haCtx.locale && typeof haCtx.locale.getLocale === 'function') return haCtx.locale.getLocale();
      } catch {
        // ignore
      }
      return 'zh';
    },
    subscribe(listener) {
      if (typeof listener !== 'function') return () => {};
      localeListeners.add(listener);
      return () => localeListeners.delete(listener);
    },
  };

  // ---- inert services --------------------------------------------
  const inertCache = new Map();
  function inertService(name) {
    if (inertCache.has(name)) return inertCache.get(name);
    if (!inertServices.has(name)) {
      inertServices.add(name);
      diagnostics.inertServices.push(name);
      warn(
        `DSH host service ${JSON.stringify(name)} has no H-Agent bridge; ` +
          'calls use an inert compatibility proxy (see diagnostics.inertServices)',
      );
    }
    let proxy;
    const target = function dshMissingService() {
      return proxy;
    };
    proxy = new Proxy(target, {
      get(_target, property) {
        if (property === 'then' || property === 'catch' || property === 'finally') return undefined;
        if (property === 'toJSON') return () => ({ service: name, unavailable: true });
        if (property === Symbol.toPrimitive) return () => `[dsh client service ${name}]`;
        if (property === 'toString') return () => `[dsh client service ${name}]`;
        if (property === 'dispose' || property === 'stop' || property === 'close') return () => {};
        if (property === 'ready' || property === 'initialized') return true;
        if (typeof property === 'string' && !property.startsWith('_')) {
          const call = `${name}.${property}`;
          if (inertServiceCalls.size < 64 && !inertServiceCalls.has(call)) {
            inertServiceCalls.add(call);
            diagnostics.inertServiceCalls.push(call);
          }
        }
        return proxy;
      },
      apply() {
        return proxy;
      },
      construct() {
        return proxy;
      },
    });
    inertCache.set(name, proxy);
    return proxy;
  }
  // For standard slot props that may never be touched: only announce the
  // inert service (and record it in diagnostics) on first real use.
  function lazyInertService(name) {
    return new Proxy(function dshLazyService() {}, {
      get(_target, property) {
        if (property === 'then' || property === 'toJSON') return undefined;
        if (property === Symbol.toPrimitive || property === 'toString') return () => `[dsh client service ${name}]`;
        return inertService(name)[property];
      },
      apply() {
        return inertService(name)();
      },
      construct() {
        return inertService(name)();
      },
    });
  }

  const noop = () => {};
  const shortcutsCatalog = createSnapshotStore([]);
  const shortcutSpecs = new Map();
  function registerShortcut(spec) {
    const id = spec && spec.id !== undefined ? String(spec.id) : '';
    if (!id) return noop;
    const record = {
      id,
      label: spec.label,
      description: spec.description,
      aliases: Array.isArray(spec.aliases) ? [...spec.aliases] : [],
      defaults: spec.defaults && typeof spec.defaults === 'object' ? { ...spec.defaults } : {},
      // DSH shortcut catalog entries expose presentation fields (`keys`,
      // `aria`) that UI shells read without optional chaining on `keys`.
      keys: Array.isArray(spec.keys) ? [...spec.keys] : [],
      aria: typeof spec.aria === 'string' ? spec.aria : '',
    };
    shortcutSpecs.set(id, record);
    shortcutsCatalog.set([...shortcutSpecs.values()]);
    return () => {
      if (shortcutSpecs.get(id) !== record) return;
      shortcutSpecs.delete(id);
      shortcutsCatalog.set([...shortcutSpecs.values()]);
    };
  }
  const layoutPanelInfo = createSnapshotStore({ activePanelId: '', panels: [] });
  function provideService(name, value) {
    const key = String(name);
    services.set(key, value);
    const dispose = () => {
      if (services.get(key) === value) services.delete(key);
    };
    cleanups.push(dispose);
    return dispose;
  }
  const reflectService = {
    provide: provideService,
    get: (name) => getService(String(name)),
  };

  // ---- H-Agent plugin catalog bridge for DSH host services --------
  function remoteFailure(code, message) {
    return { ok: false, error: { code, message } };
  }
  async function remoteAnswer(run) {
    try {
      return { ok: true, value: await run() };
    } catch (error) {
      return remoteFailure(
        error && error.code ? String(error.code) : 'request-failed',
        error && error.message ? String(error.message) : String(error),
      );
    }
  }
  async function hAgentRequest(path, init) {
    if (typeof fetch !== 'function') throw new Error('fetch is unavailable in this browser');
    const options = init || {};
    const headers = {
      Accept: 'application/json',
      'X-H-Agent-Protocol': '1',
      ...(options.body !== undefined ? { 'Content-Type': 'application/json' } : {}),
      ...(options.headers && typeof options.headers === 'object' ? options.headers : {}),
    };
    try {
      if (typeof sessionStorage !== 'undefined') {
        const token = sessionStorage.getItem('h-agent.token');
        if (token) headers.Authorization = `Bearer ${token}`;
      }
    } catch {
      // sessionStorage can be blocked; the server may still accept local reads
    }
    const response = await fetch(path, { ...options, headers });
    let payload = null;
    try {
      payload = await response.json();
    } catch {
      payload = null;
    }
    if (!response.ok) {
      const detail = payload && payload.error;
      const failure = new Error(
        detail && detail.message ? String(detail.message) : `H-Agent request failed (${response.status})`,
      );
      if (detail && detail.code) failure.code = String(detail.code);
      throw failure;
    }
    return payload;
  }
  async function hAgentPlugins() {
    const catalog = await hAgentRequest('/api/plugins');
    return catalog && Array.isArray(catalog.plugins) ? catalog.plugins : [];
  }
  function dshPluginId(plugin) {
    return String((plugin && (plugin.id || plugin.name)) || '');
  }
  function dshBundleView(plugin) {
    const id = dshPluginId(plugin);
    const source = plugin && typeof plugin.source === 'string' ? plugin.source : 'plugin';
    const builtin = source === 'builtin' || source === 'market';
    const enabled = !!(plugin && plugin.enabled !== false);
    const description = plugin && typeof plugin.description === 'string' ? plugin.description : '';
    return {
      name: id,
      official: builtin,
      availability: 'installed',
      installed: true,
      listedByDefault: true,
      optional: !builtin,
      removable: source === 'process' || source === 'market',
      enabled,
      version: plugin && plugin.version ? String(plugin.version) : '0.0.0',
      source,
      description,
      meta: {
        title: plugin && typeof plugin.name === 'string' && plugin.name !== '' ? plugin.name : id,
        description,
      },
      ...(builtin ? { readOnlyReason: 'builtin' } : {}),
      rows: [
        {
          rowId: id,
          moduleName: id,
          entryId: id,
          enabled,
          phase: enabled ? 'active' : 'disabled',
          ...(builtin ? { readOnlyReason: 'builtin' } : {}),
        },
      ],
    };
  }
  function dshPluginLiveView(plugin) {
    const id = dshPluginId(plugin);
    const source = plugin && typeof plugin.source === 'string' ? plugin.source : 'plugin';
    const enabled = !!(plugin && plugin.enabled !== false);
    return {
      entryId: id,
      enabled,
      fiberPhase: enabled ? 'active' : 'disabled',
      ...(source === 'builtin' ? { readOnlyReason: 'builtin' } : {}),
    };
  }

  const remoteEventListeners = new Map();
  function emitRemoteEvent(name, payload) {
    const key = String(name);
    const listeners = remoteEventListeners.get(key);
    if (!listeners) return;
    for (const listener of [...listeners]) {
      try {
        listener(payload);
      } catch (error) {
        diagnostics.errors.push(`remote event ${key}: ${error && error.message ? error.message : error}`);
      }
    }
  }
  function onRemoteEvent(name, listener) {
    if (typeof listener !== 'function') return noop;
    const key = String(name);
    if (!remoteEventListeners.has(key)) remoteEventListeners.set(key, new Set());
    const listeners = remoteEventListeners.get(key);
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
      if (listeners.size === 0 && remoteEventListeners.get(key) === listeners) remoteEventListeners.delete(key);
    };
  }
  const localEventListeners = new Map();
  function emitLocalEvent(name, payload) {
    const key = String(name);
    const listeners = localEventListeners.get(key);
    if (!listeners) return;
    for (const listener of [...listeners]) {
      try {
        listener(payload);
      } catch (error) {
        diagnostics.errors.push(`local event ${key}: ${error && error.message ? error.message : error}`);
      }
    }
  }
  function onLocalEvent(name, listener) {
    if (typeof listener !== 'function') return noop;
    const key = String(name);
    if (!localEventListeners.has(key)) localEventListeners.set(key, new Set());
    const listeners = localEventListeners.get(key);
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
      if (listeners.size === 0 && localEventListeners.get(key) === listeners) localEventListeners.delete(key);
    };
  }
  // Every imported plugin adapter runs in the same page, so DSH events stay
  // cross-plugin like one Cordis process: publishEvent fans an event out to
  // this adapter's `ctx.on` and `remote.$on` listeners as well as other
  // adapters via a window CustomEvent (the source id prevents echo loops).
  const adapterEventSource = `${pluginInfo.id || DSH_PACKAGE_NAME}:${Date.now().toString(36)}:${Math.random().toString(36).slice(2, 8)}`;
  function publishEvent(name, payload) {
    const key = String(name);
    emitLocalEvent(key, payload);
    emitRemoteEvent(key, payload);
    try {
      if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
        window.dispatchEvent(new CustomEvent('h-agent:dsh-event', { detail: { source: adapterEventSource, name: key, payload } }));
      }
    } catch {
      // cross-plugin delivery is best-effort
    }
  }
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    const onSharedDshEvent = (event) => {
      const detail = event && event.detail;
      if (!detail || typeof detail !== 'object' || detail.source === adapterEventSource) return;
      if (typeof detail.name !== 'string' || detail.name === '') return;
      emitLocalEvent(detail.name, detail.payload);
      emitRemoteEvent(detail.name, detail.payload);
    };
    window.addEventListener('h-agent:dsh-event', onSharedDshEvent);
    cleanups.push(() => window.removeEventListener('h-agent:dsh-event', onSharedDshEvent));
  }
  function announcePluginChange(event) {
    publishEvent('plugin-manager/changed', event);
    try {
      if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof Event === 'function') {
        window.dispatchEvent(new Event('h-agent:plugins-changed'));
      }
    } catch {
      // the event is advisory; the catalog reload also happened server-side
    }
  }
  // DSH install specs bridge to H-Agent's importer: local paths/`file://` URLs,
  // `.tar`/`.tar.gz`/`.tgz` and tarball URLs, npm package specs, and git specs.
  // The importer downloads and verifies remote artifacts before installing.
  function pluginSourceSpec(spec) {
    const value = String(spec ?? '').trim();
    if (value === '') return null;
    if (value.startsWith('file://')) {
      let source = value.slice('file://'.length);
      try {
        source = decodeURIComponent(source);
      } catch {
        // keep the raw path
      }
      return { source, kind: 'path' };
    }
    if (/^[A-Za-z]:[\\/]/.test(value)) return { source: value, kind: 'path' };
    if (
      value.startsWith('\\\\') ||
      value.startsWith('/') ||
      value.startsWith('./') ||
      value.startsWith('../') ||
      value.startsWith('.\\') ||
      value.startsWith('..\\')
    ) {
      return { source: value, kind: 'path' };
    }
    if (/^npm:/i.test(value)) return { source: value, kind: 'registry' };
    if (/^git\+/i.test(value) || /^github:/i.test(value) || /^git@/i.test(value)) {
      return { source: value, kind: 'git' };
    }
    if (/^https?:\/\//i.test(value)) {
      const withoutFragment = value.split(/[?#]/)[0].toLowerCase();
      if (/\.(tgz|tar\.gz|tar)$/.test(withoutFragment)) return { source: value, kind: 'tarball' };
      if (
        /\.git$/.test(withoutFragment) ||
        /^https?:\/\/([^/]*\.)?(github|gitlab|bitbucket|gitee|codeberg)\./i.test(value)
      ) {
        return { source: value, kind: 'git' };
      }
      return { source: value, kind: 'tarball' };
    }
    if (
      /^@[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+(?:@[A-Za-z0-9._+-]+)?$/.test(value) ||
      /^[A-Za-z0-9._-]+(?:@[A-Za-z0-9._+-]+)?$/.test(value)
    ) {
      return { source: value, kind: 'registry' };
    }
    return null;
  }
  function sourceWithRegistry(source, kind, registry) {
    if (kind !== 'registry' || typeof registry !== 'string' || registry.trim() === '') return source;
    const url = registry.trim();
    if (!/^https?:\/\//i.test(url)) return source;
    const packageSpec = source.replace(/^npm:/i, '').split('?registry=')[0];
    return `npm:${packageSpec}?registry=${encodeURIComponent(url)}`;
  }
  function npmPackageCandidates(name) {
    const value = String(name ?? '').trim();
    const candidates = [value];
    if (value && !value.startsWith('@')) {
      const scoped = [];
      for (let index = value.indexOf('-'); index > 0; index = value.indexOf('-', index + 1)) {
        const scope = value.slice(0, index);
        const packageName = value.slice(index + 1);
        if (scope && packageName) scoped.push(`@${scope}/${packageName}`);
      }
      scoped.sort((left, right) => right.indexOf('/') - left.indexOf('/') || left.localeCompare(right));
      candidates.push(...scoped);
    }
    return candidates;
  }
  function semverParts(version) {
    const raw = String(version ?? '').trim().replace(/^v/i, '');
    const dash = raw.indexOf('-');
    const core = (dash >= 0 ? raw.slice(0, dash) : raw).split('.').map((part) => Number(part) || 0);
    const prerelease = dash >= 0 ? raw.slice(dash + 1).split('.') : [];
    return { core: [core[0] || 0, core[1] || 0, core[2] || 0], prerelease };
  }
  function compareSemver(left, right) {
    const a = semverParts(left);
    const b = semverParts(right);
    for (let index = 0; index < 3; index += 1) {
      if (a.core[index] !== b.core[index]) return a.core[index] - b.core[index];
    }
    if (a.prerelease.length === 0 && b.prerelease.length === 0) return 0;
    if (a.prerelease.length === 0) return 1;
    if (b.prerelease.length === 0) return -1;
    for (let index = 0; index < Math.max(a.prerelease.length, b.prerelease.length); index += 1) {
      if (a.prerelease[index] === undefined) return -1;
      if (b.prerelease[index] === undefined) return 1;
      const leftPart = a.prerelease[index];
      const rightPart = b.prerelease[index];
      const leftNumber = /^\d+$/.test(leftPart) ? Number(leftPart) : NaN;
      const rightNumber = /^\d+$/.test(rightPart) ? Number(rightPart) : NaN;
      if (Number.isFinite(leftNumber) && Number.isFinite(rightNumber) && leftNumber !== rightNumber) {
        return leftNumber - rightNumber;
      }
      if (leftPart !== rightPart) return leftPart < rightPart ? -1 : 1;
    }
    return 0;
  }
  async function fetchNpmJson(url, timeoutMs) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    try {
      const response = await fetch(url, { signal: controller.signal, headers: { Accept: 'application/json' } });
      if (!response.ok) {
        const error = new Error(`npm registry answered HTTP ${response.status}`);
        error.status = response.status;
        throw error;
      }
      return await response.json();
    } finally {
      clearTimeout(timer);
    }
  }
  const dshRemoteService = {
    get workspaceFiles() {
      return haCtx.remote && haCtx.remote.workspaceFiles
        ? haCtx.remote.workspaceFiles
        : inertService('remote.workspaceFiles');
    },
    get $host() {
      const base = haCtx.remote && haCtx.remote.$host && typeof haCtx.remote.$host === 'object' ? haCtx.remote.$host : {};
      return { isLoopback: true, ...base };
    },
    $on: onRemoteEvent,
    $off(name, listener) {
      const listeners = remoteEventListeners.get(String(name));
      if (listeners) listeners.delete(listener);
    },
    $emit(name, payload) {
      publishEvent(name, payload);
    },
    // H-Agent has no DSH Host settings daemon. The one namespace with a
    // browser-visible meaning (`ui-settings.enabled`, the developer-tools
    // preference) is bridged onto a page-local value; describe/mutate answer
    // with real namespaced views so DSH's settings mirror and config forms work.
    settings: {
      describe: async () => ({ ok: true, value: settingsDescribeView() }),
      mutate: async (namespace, ops, expectedRevision) => mutateSettings(namespace, ops, expectedRevision),
      // H-Agent's settings document is its own `#/settings` view. Mapping the
      // DSH "open settings document" gesture there keeps the real
      // settings-general action usable instead of returning unsupported.
      openSettingsDocument: async () => {
        if (typeof window === 'undefined' || !window.location) {
          return remoteFailure('unsupported', 'H-Agent settings can only be opened from a browser window');
        }
        try {
          const already = window.location.hash === '#/settings';
          window.location.hash = '#/settings';
          if (already && typeof window.dispatchEvent === 'function' && typeof Event === 'function') {
            window.dispatchEvent(new Event('hashchange'));
          }
          return { ok: true, value: { opened: true } };
        } catch (error) {
          return remoteFailure(
            'operation-error',
            `could not open H-Agent settings: ${error && error.message ? error.message : String(error)}`,
          );
        }
      },
    },
    pluginManager: {
      listBundles: () =>
        remoteAnswer(async () => (await hAgentPlugins()).map(dshBundleView).filter((item) => item.name !== '')),
      listPlugins: () =>
        remoteAnswer(async () => (await hAgentPlugins()).map(dshPluginLiveView).filter((item) => item.entryId !== '')),
      async setBundleEnabled(name, enabled) {
        const answer = await remoteAnswer(() =>
          hAgentRequest(
            `/api/plugins/${encodeURIComponent(String(name))}/${enabled ? 'enable' : 'disable'}`,
            { method: 'POST' },
          ),
        );
        if (!answer.ok) return answer;
        announcePluginChange({ name: String(name), enabled: !!enabled });
        return { ok: true, value: { application: 'applied' } };
      },
      async removeBundle(name) {
        const target = String(name);
        const answer = await remoteAnswer(() =>
          hAgentRequest(`/api/plugins/${encodeURIComponent(target)}/remove`, { method: 'POST' }),
        );
        if (!answer.ok) return answer;
        announcePluginChange({ name: target, enabled: false, removed: true });
        return { ok: true, value: { application: 'applied' } };
      },
      setPluginEnabled(entryId, enabled) {
        return dshRemoteService.pluginManager.setBundleEnabled(entryId, enabled);
      },
      registries: () =>
        remoteAnswer(async () => ({
          registry: 'https://registry.npmjs.org/',
          resolved: 'https://registry.npmjs.org/',
          fallbackRegistries: ['https://registry.npmmirror.com/'],
        })),
      listVersions: (packageName) =>
        remoteAnswer(async () => {
          if (typeof fetch !== 'function') {
            return {
              status: 'refused',
              problem: 'unknown',
              reason: 'browser fetch is unavailable, so npm versions cannot be listed',
              attempts: [],
            };
          }
          const id = String(packageName ?? '').trim();
          const installedPlugin = (await hAgentPlugins()).find((item) => dshPluginId(item) === id);
          const installed = installedPlugin && installedPlugin.version ? String(installedPlugin.version) : '';
          const registries = ['https://registry.npmjs.org', 'https://registry.npmmirror.com'];
          const candidates = npmPackageCandidates(id);
          const attempts = [];
          let lastProblem = 'not-found';
          let lastReason = `package ${id} was not found in any npm registry`;
          for (const registry of registries) {
            let registryProblem = '';
            let registryReason = '';
            let found = null;
            for (const candidate of candidates) {
              try {
                const document = await fetchNpmJson(
                  `${registry}/${encodeURIComponent(candidate)}`,
                  8000,
                );
                if (document && document.versions && typeof document.versions === 'object') {
                  found = { candidate, document };
                  break;
                }
                registryProblem = 'unknown';
                registryReason = 'npm registry returned no versions map';
              } catch (error) {
                const status = Number(error && error.status);
                if (status === 404 || status === 403 || status === 401) {
                  registryProblem = 'not-found';
                  registryReason = `package ${candidate} was not found`;
                } else {
                  registryProblem = 'network';
                  registryReason = error && error.message ? String(error.message) : String(error);
                  break;
                }
              }
            }
            if (!found) {
              attempts.push({
                registry,
                problem: registryProblem || 'not-found',
                reason: registryReason || `package ${id} was not found`,
              });
              lastProblem = registryProblem || 'not-found';
              lastReason = registryReason || lastReason;
              continue;
            }
            attempts.push({ registry });
            const { candidate, document } = found;
            const tags = document['dist-tags'] && typeof document['dist-tags'] === 'object'
              ? document['dist-tags']
              : {};
            const times = document.time && typeof document.time === 'object' ? document.time : {};
            const versions = [];
            for (const [version, manifest] of Object.entries(document.versions)) {
              if (!manifest || typeof manifest !== 'object') continue;
              if (installed && compareSemver(version, installed) <= 0) continue;
              if (version === installed) continue;
              const tagsForVersion = Object.entries(tags)
                .filter(([, value]) => value === version)
                .map(([tag]) => tag);
              const entry = {
                version,
                tags: tagsForVersion,
                bundle: !!(manifest.dsh && typeof manifest.dsh === 'object'),
                prerelease: version.includes('-'),
              };
              if (typeof manifest.deprecated === 'string' && manifest.deprecated !== '') {
                entry.deprecated = manifest.deprecated;
              }
              if (typeof times[version] === 'string') entry.publishedAt = times[version];
              versions.push(entry);
            }
            versions.sort((left, right) => compareSemver(right.version, left.version));
            return {
              status: 'listed',
              installed: installed || (installedPlugin && installedPlugin.version) || '0.0.0',
              registry,
              versions,
              omitted: 0,
              attempts,
            };
          }
          return {
            status: 'refused',
            problem: lastProblem,
            reason: lastReason,
            attempts,
          };
        }),
      inspect: (spec, options) =>
        remoteAnswer(async () => {
          const target = String(spec ?? '').trim();
          const parsed = pluginSourceSpec(target);
          if (!parsed) {
            return {
              status: 'refused',
              problem: 'unknown',
              reason:
                'enter a plugin directory, .tar/.tar.gz/.tgz path, npm package name, git URL, or tarball URL',
            };
          }
          const source = sourceWithRegistry(
            parsed.source,
            parsed.kind,
            options && typeof options === 'object' ? options.registry : '',
          );
          try {
            const report = await hAgentRequest('/api/plugins/import', {
              method: 'POST',
              body: JSON.stringify({ path: source, dryRun: true }),
            });
            const name = String((report && report.name) || '');
            if (name === '') {
              return {
                status: 'refused',
                problem: 'not-bundle',
                reason: 'the H-Agent importer did not report a plugin name for this package',
              };
            }
            return {
              status: 'accepted',
              kind: parsed.kind,
              bundle: true,
              name,
              version: String((report && report.version) || ''),
              description: String((report && report.description) || ''),
              spec: target,
              registry: parsed.kind === 'registry' ? (options && options.registry) || null : null,
            };
          } catch (error) {
            const message = error && error.message ? String(error.message) : String(error);
            return {
              status: 'refused',
              problem: /not a directory|cannot read|no such file/i.test(message)
                ? 'not-package'
                : /network|timed out|failed to|HTTP \d|failed: /i.test(message)
                  ? 'network'
                  : 'unknown',
              reason: message,
            };
          }
        }),
      installBundle: (spec, options) =>
        remoteAnswer(async () => {
          const settings = options && typeof options === 'object' ? options : {};
          const target = String(spec ?? '').trim();
          const parsed = pluginSourceSpec(target);
          const failed = (bundle, code, message, stage) => ({
            application: 'failed',
            bundle,
            error: { code, diagnostic: message },
            packageResult: { exitCode: 1, kind: code, output: message },
            failedAt: 'install',
            stage: stage || 'install',
            enabled: false,
          });
          if (!parsed) {
            return failed(
              target,
              'unsupported',
              'enter a plugin directory, .tar/.tar.gz/.tgz path, npm package name, git URL, or tarball URL',
            );
          }
          const source = sourceWithRegistry(parsed.source, parsed.kind, settings.registry);
          let report;
          try {
            report = await hAgentRequest('/api/plugins/import', {
              method: 'POST',
              body: JSON.stringify({ path: source, force: false }),
            });
          } catch (error) {
            const message = error && error.message ? String(error.message) : String(error);
            return failed(
              target,
              /network|timed out|failed to|HTTP \d|failed: /i.test(message) ? 'network' : 'operation-error',
              message,
            );
          }
          const bundle = String((report && report.name) || '');
          const version = String((report && report.version) || '');
          const enabled = settings.enabled === true;
          if (enabled && bundle !== '') {
            try {
              await hAgentRequest(`/api/plugins/${encodeURIComponent(bundle)}/enable`, { method: 'POST' });
            } catch (error) {
              return {
                application: 'failed',
                bundle,
                version,
                error: {
                  code: 'operation-error',
                  diagnostic: error && error.message ? String(error.message) : String(error),
                },
                packageResult: { exitCode: 1, kind: 'operation-error', output: '' },
                failedAt: 'install',
                stage: 'enable',
                enabled: false,
              };
            }
          }
          announcePluginChange({ name: bundle, enabled, installed: true });
          return { application: 'applied', bundle, version, enabled };
        }),
      cancelInstall: () =>
        remoteAnswer(async () => ({
          status: 'too-late',
          reason: 'H-Agent installs a local plugin synchronously; there is no DSH install transaction to cancel',
        })),
      waitForInstall: () => remoteAnswer(async () => null),
      updateBundle: (name, to, options) =>
        remoteAnswer(async () => {
          const target = String(name ?? '').trim();
          const settings = options && typeof options === 'object' ? options : {};
          try {
            let report;
            const pinned =
              typeof settings.spec === 'string' && settings.spec.trim() !== ''
                ? settings.spec.trim()
                : typeof to === 'string' && to.trim() !== ''
                  ? `${target}@${to.trim()}`
                  : '';
            if (pinned !== '') {
              const parsed = pluginSourceSpec(pinned);
              const source = parsed
                ? sourceWithRegistry(parsed.source, parsed.kind, settings.registry)
                : pinned;
              report = await hAgentRequest('/api/plugins/import', {
                method: 'POST',
                body: JSON.stringify({ path: source, name: target, force: true }),
              });
            } else {
              report = await hAgentRequest(`/api/plugins/${encodeURIComponent(target)}/update`, {
                method: 'POST',
              });
            }
            const bundle = String((report && report.name) || target);
            const version = String((report && report.version) || '');
            announcePluginChange({ name: bundle, enabled: undefined, updated: true });
            return { step: 'install', result: { application: 'applied', bundle, version } };
          } catch (error) {
            return {
              step: 'check',
              result: {
                application: 'failed',
                bundle: target,
                error: {
                  code: 'operation-error',
                  diagnostic: error && error.message ? String(error.message) : String(error),
                },
              },
            };
          }
        }),
      readBundleDetail: (name) =>
        remoteAnswer(async () => {
          const wanted = String(name);
          const plugin = (await hAgentPlugins()).find((item) => dshPluginId(item) === wanted);
          if (!plugin) return { status: 'none' };
          const id = dshPluginId(plugin);
          const title = plugin && typeof plugin.name === 'string' && plugin.name !== '' ? plugin.name : id;
          const lines = [`# ${title}`, ''];
          if (plugin.description) lines.push(String(plugin.description), '');
          lines.push(`- ID: \`${id}\``);
          if (plugin.version) lines.push(`- Version: \`${String(plugin.version)}\``);
          if (plugin.source) lines.push(`- Source: \`${String(plugin.source)}\``);
          lines.push(`- Enabled: ${plugin.enabled === false ? 'no' : 'yes'}`);
          if (Array.isArray(plugin.tools) && plugin.tools.length > 0) {
            lines.push('', '## Tools', '', ...plugin.tools.map((tool) => `- \`${String(tool)}\``));
          }
          if (Array.isArray(plugin.permissions) && plugin.permissions.length > 0) {
            lines.push('', '## Permissions', '', ...plugin.permissions.map((permission) => `- \`${String(permission)}\``));
          }
          if (typeof plugin.homepage === 'string' && plugin.homepage !== '') {
            lines.push('', `[Project page](${plugin.homepage})`);
          }
          return { status: 'found', path: 'README.md', markdown: lines.join('\n') };
        }),
    },
    pluginInventory: {
      list: async () => ({ ok: true, value: { managementAvailable: true } }),
    },
    pluginRegistryProbe: {
      fastest: () =>
        remoteAnswer(async () => {
          if (typeof fetch !== 'function') {
            throw new Error('browser fetch is unavailable');
          }
          const registries = ['https://registry.npmjs.org/', 'https://registry.npmmirror.com/'];
          const probes = registries.map(async (registry) => {
            const controller = new AbortController();
            const timer = setTimeout(() => controller.abort(), 1500);
            try {
              const response = await fetch(`${registry}-/ping`, { signal: controller.signal });
              if (!response.ok) throw new Error(`HTTP ${response.status}`);
              return registry;
            } finally {
              clearTimeout(timer);
            }
          });
          return await Promise.any(probes);
        }),
    },
  };

  const clientSyncStore = createSnapshotStore({ syncing: false, failures: [] });
  const modulesReleaseStore = createSnapshotStore(undefined);
  const modulesService = {
    entries: {
      state: clientSyncStore,
      releaseChange: modulesReleaseStore,
      dismissRelease: () => modulesReleaseStore.set(undefined),
      async retry() {
        clientSyncStore.set({ syncing: true, failures: [] });
        try {
          if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof Event === 'function') {
            window.dispatchEvent(new Event('h-agent:plugins-changed'));
          }
          publishEvent('connection/reset', {});
          clientSyncStore.set({ syncing: false, failures: [] });
        } catch (error) {
          const message = error && error.message ? error.message : String(error);
          clientSyncStore.set({ syncing: false, failures: [{ id: String(pluginInfo.id || DSH_PACKAGE_NAME), message }] });
          throw error;
        }
      },
    },
  };
  // ---- DSH settings bridge (ui-settings) ---------------------------
  // H-Agent has no DSH Host settings daemon. DSH's settings contract expects
  // a describe document `{ namespaces, writable, hasDocument }` and revisioned
  // namespace mutations. Only `ui-settings` has a meaning in this page: its
  // scalar `enabled` preference (developer tools) is stored under
  // `h-agent.dsh.ui-settings`; all other namespaces stay unserved instead of
  // being invented, so DSH consumers correctly report their forms unavailable.
  const UI_SETTINGS_NAMESPACE = 'ui-settings';
  const UI_SETTINGS_STORAGE_KEY = 'h-agent.dsh.ui-settings';
  const UI_SETTINGS_DEFAULT = Object.freeze({ enabled: true });
  // Serialized Schemastery node for Schema.object({ enabled: Schema.boolean().default(true) }),
  // mirroring DSH's DeveloperToolsSettingsSchema so ConfigForm validation accepts the view.
  const UI_SETTINGS_SCHEMA = {
    uid: 5,
    refs: {
      4: { type: 'boolean', meta: { default: true } },
      5: { type: 'object', meta: { default: {} }, dict: { enabled: 4 } },
    },
  };
  const settingsSource = `${pluginInfo.id || DSH_PACKAGE_NAME}:${Date.now().toString(36)}:${Math.random().toString(36).slice(2, 8)}`;
  function readStoredUiSettings() {
    try {
      if (typeof localStorage === 'undefined') return undefined;
      const raw = localStorage.getItem(UI_SETTINGS_STORAGE_KEY);
      if (!raw) return undefined;
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === 'object' && typeof parsed.enabled === 'boolean') {
        return { enabled: parsed.enabled };
      }
    } catch {
      // blocked or malformed storage falls back to defaults
    }
    return undefined;
  }
  function persistUiSettings(enabled, hasUserLayer) {
    try {
      if (typeof localStorage === 'undefined') return;
      if (hasUserLayer) localStorage.setItem(UI_SETTINGS_STORAGE_KEY, JSON.stringify({ enabled: !!enabled }));
      else localStorage.removeItem(UI_SETTINGS_STORAGE_KEY);
    } catch {
      // storage is optional; the in-memory value still serves this page
    }
  }
  let uiSettingsRevision = 0;
  let uiSettingsUser = readStoredUiSettings();
  let uiSettingsState = {
    enabled: uiSettingsUser ? uiSettingsUser.enabled : UI_SETTINGS_DEFAULT.enabled,
  };
  const developerToolsStore = createSnapshotStore(uiSettingsState.enabled);
  function uiSettingsNamespaceView() {
    return {
      ns: UI_SETTINGS_NAMESPACE,
      revision: uiSettingsRevision,
      value: { enabled: uiSettingsState.enabled },
      base: { enabled: UI_SETTINGS_DEFAULT.enabled },
      ...(uiSettingsUser ? { user: { enabled: uiSettingsUser.enabled } } : {}),
      schema: UI_SETTINGS_SCHEMA,
    };
  }
  function settingsDescribeView() {
    return {
      namespaces: [uiSettingsNamespaceView()],
      writable: true,
      hasDocument: typeof window !== 'undefined' && !!window.location,
    };
  }
  const configFormsStore = createSnapshotStore({
    status: 'ready',
    view: settingsDescribeView(),
    error: null,
  });
  const configControllers = new Map();
  function publishUiSettings() {
    developerToolsStore.set(uiSettingsState.enabled);
    configFormsStore.set({
      status: 'ready',
      view: settingsDescribeView(),
      error: null,
    });
    for (const controller of configControllers.values()) controller.derive();
  }
  function broadcastSettingsChanged() {
    publishEvent('settings/document-updated', {});
    try {
      if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
        window.dispatchEvent(
          new CustomEvent('h-agent:dsh-settings-changed', {
            detail: {
              source: settingsSource,
              revision: uiSettingsRevision,
              enabled: uiSettingsState.enabled,
              user: !!uiSettingsUser,
            },
          }),
        );
      }
    } catch {
      // cross-plugin notification is advisory
    }
  }
  function adoptUiSettings(detail) {
    let changed = false;
    const revision = Number(detail.revision);
    if (Number.isFinite(revision) && revision > uiSettingsRevision) {
      uiSettingsRevision = revision;
      changed = true;
    }
    const enabled = detail.enabled === true;
    const hasUserLayer = detail.user === true;
    if (enabled !== uiSettingsState.enabled || hasUserLayer !== !!uiSettingsUser) {
      uiSettingsState = { enabled };
      uiSettingsUser = hasUserLayer ? { enabled } : undefined;
      changed = true;
    }
    if (!changed) return;
    publishUiSettings();
    emitRemoteEvent('settings/document-updated', {});
    emitLocalEvent('settings/document-updated', {});
  }
  function mutateSettings(namespace, ops, expectedRevision) {
    const ns = String(namespace ?? '');
    if (ns !== UI_SETTINGS_NAMESPACE) {
      return remoteFailure(
        'unsupported',
        `H-Agent only bridges the ${UI_SETTINGS_NAMESPACE} settings namespace; ${ns || '(empty)'} is not served`,
      );
    }
    if (expectedRevision !== undefined && expectedRevision !== null) {
      const expected = Number(expectedRevision);
      if (!Number.isInteger(expected) || expected !== uiSettingsRevision) {
        return remoteFailure(
          'conflict',
          `settings revision mismatch: expected ${String(expectedRevision)}, current ${uiSettingsRevision}`,
        );
      }
    }
    if (!Array.isArray(ops)) return remoteFailure('invalid', 'settings mutate expects an array of field operations');
    if (ops.length === 0) return { ok: true, value: uiSettingsNamespaceView() };
    let nextEnabled = uiSettingsState.enabled;
    let nextUser = uiSettingsUser ? { ...uiSettingsUser } : undefined;
    for (const op of ops) {
      if (!op || typeof op !== 'object') return remoteFailure('invalid', 'settings operation must be an object');
      const kind = String(op.op ?? '');
      const path = Array.isArray(op.path) ? op.path.map(String) : [];
      if (path.length !== 1 || path[0] !== 'enabled') {
        return remoteFailure(
          'unsupported',
          `the ${UI_SETTINGS_NAMESPACE} namespace only exposes the scalar field "enabled"`,
        );
      }
      if (kind === 'set') {
        if (typeof op.value !== 'boolean') return remoteFailure('invalid', '"enabled" must be a boolean');
        nextEnabled = op.value;
        nextUser = { enabled: op.value };
      } else if (kind === 'unset') {
        nextEnabled = UI_SETTINGS_DEFAULT.enabled;
        nextUser = undefined;
      } else {
        return remoteFailure('invalid', `unsupported settings operation ${JSON.stringify(kind)}`);
      }
    }
    uiSettingsState = { enabled: nextEnabled };
    uiSettingsUser = nextUser;
    uiSettingsRevision += 1;
    persistUiSettings(nextEnabled, !!nextUser);
    publishUiSettings();
    broadcastSettingsChanged();
    return { ok: true, value: uiSettingsNamespaceView() };
  }
  const configFormsFace = {
    getSnapshot: () => configFormsStore.getSnapshot(),
    get: () => configFormsStore.getSnapshot(),
    subscribe: (listener) => configFormsStore.subscribe(listener),
    ensure: () => Promise.resolve(),
    set: (next) => configFormsStore.set(next),
    update: (next) => configFormsStore.update(next),
  };
  function createConfigController(namespace) {
    const local = createSnapshotStore({
      status: 'loading',
      value: undefined,
      base: undefined,
      user: undefined,
      revision: undefined,
      writable: true,
    });
    const controller = {
      getSnapshot: () => local.getSnapshot(),
      subscribe: (listener) => local.subscribe(listener),
      set: (field, value) => controller.mutate([{ op: 'set', path: [String(field)], value }]),
      unset: (field) => controller.mutate([{ op: 'unset', path: [String(field)] }]),
      async mutate(ops, expectedRevision) {
        const answer = mutateSettings(namespace, ops, expectedRevision);
        if (!answer.ok) return false;
        controller.derive();
        return true;
      },
      derive() {
        if (namespace === UI_SETTINGS_NAMESPACE) {
          const view = uiSettingsNamespaceView();
          local.set({
            status: 'ready',
            value: { enabled: view.value.enabled },
            base: { enabled: view.base.enabled },
            user: view.user ? { enabled: view.user.enabled } : undefined,
            revision: view.revision,
            writable: true,
          });
          return;
        }
        local.set({
          status: 'unavailable',
          value: undefined,
          base: undefined,
          user: undefined,
          revision: undefined,
          writable: true,
        });
      },
    };
    controller.derive();
    return controller;
  }
  const configFormsService = {
    describe: () => configFormsFace,
    developerTools: {
      enabled: {
        getSnapshot: () => developerToolsStore.getSnapshot(),
        subscribe: (listener) => developerToolsStore.subscribe(listener),
      },
      async setEnabled(next) {
        const answer = mutateSettings(UI_SETTINGS_NAMESPACE, [
          { op: 'set', path: ['enabled'], value: !!next },
        ]);
        if (!answer.ok) {
          throw new Error(
            'Developer tools preference was not saved: ' +
              (answer.error && answer.error.message ? answer.error.message : 'refused'),
          );
        }
      },
    },
    get: (id) => {
      const namespace = String(id ?? '');
      let controller = configControllers.get(namespace);
      if (!controller) {
        controller = createConfigController(namespace);
        configControllers.set(namespace, controller);
      } else {
        controller.derive();
      }
      return controller;
    },
    whileServed(namespaces, register) {
      const wanted = Array.isArray(namespaces) ? namespaces.map(String) : [];
      let off;
      const sync = () => {
        const served = new Set(configFormsStore.getSnapshot().view.namespaces.map((view) => view.ns));
        const active = wanted.some((ns) => served.has(ns));
        if (active && !off) off = register(served);
        else if (!active && off) {
          off();
          off = undefined;
        }
      };
      const unsubscribe = configFormsStore.subscribe(sync);
      sync();
      return () => {
        unsubscribe();
        if (off) {
          off();
          off = undefined;
        }
      };
    },
  };
  if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
    const onSharedSettings = (event) => {
      const detail = event && event.detail;
      if (!detail || typeof detail !== 'object' || detail.source === settingsSource) return;
      adoptUiSettings(detail);
    };
    window.addEventListener('h-agent:dsh-settings-changed', onSharedSettings);
    cleanups.push(() => window.removeEventListener('h-agent:dsh-settings-changed', onSharedSettings));
    const onStorageSettings = (event) => {
      if (!event || event.key !== UI_SETTINGS_STORAGE_KEY) return;
      const stored = readStoredUiSettings();
      const enabled = stored ? stored.enabled : UI_SETTINGS_DEFAULT.enabled;
      if (enabled === uiSettingsState.enabled && !!stored === !!uiSettingsUser) return;
      uiSettingsRevision += 1;
      uiSettingsState = { enabled };
      uiSettingsUser = stored || undefined;
      publishUiSettings();
      emitRemoteEvent('settings/document-updated', {});
      emitLocalEvent('settings/document-updated', {});
    };
    window.addEventListener('storage', onStorageSettings);
    cleanups.push(() => window.removeEventListener('storage', onStorageSettings));
  }
  const layoutService = {
    toggleSidebar: noop,
    setWidth: noop,
    openSidebar: noop,
    closeSidebar: noop,
    selectPanel(panelId) {
      const id = String(panelId ?? '');
      layoutPanelInfo.set({ ...layoutPanelInfo.getSnapshot(), activePanelId: id });
      if (id === '' || typeof haCtx.navigate !== 'function') return;
      try {
        const owner = String(pluginInfo.id || DSH_PACKAGE_NAME);
        haCtx.navigate(`#/p/${encodeURIComponent(owner)}/${encodeURIComponent(`dsh-panel-${id}`)}`);
      } catch (error) {
        diagnostics.errors.push(`layout.selectPanel: ${error && error.message ? error.message : error}`);
      }
    },
    panelInfo: layoutPanelInfo,
  };

  const services = new Map([
    ['layout', layoutService],
    ['reflect', reflectService],
    ['shortcuts', { catalog: shortcutsCatalog, register: registerShortcut }],
    ['productAnalytics', { track: noop }],
    ['uiWorkspace', { startSession: noop, selectWorkspace: noop }],
    [
      'remoteAccess',
      {
        can: () => true,
        use: () => true,
        whenAccess: (_name, callback) => {
          if (typeof callback !== 'function') return noop;
          try {
            const result = callback();
            const dispose = normalizeDisposer(result);
            if (dispose) {
              cleanups.push(dispose);
              return dispose;
            }
          } catch (error) {
            diagnostics.errors.push('remoteAccess.whenAccess: ' + (error && error.message ? error.message : error));
          }
          return noop;
        },
      },
    ],
    ['connection', { state: createSnapshotStore({ status: 'connected' }), reconnect: noop }],
    ['theme', { resolveTheme: () => ({}), useTheme: () => ({}) }],
    ['modules', modulesService],
    ['configForms', configFormsService],
    ['inputTriggers', { registerSource: () => noop }],
    [
      'uiConversation',
      {
        userText: {
          register: (rule) => {
            if (!rule || typeof rule !== 'object' || typeof rule.match !== 'function') return noop;
            if (!userTextRules.includes(rule)) userTextRules.push(rule);
            return () => {
              const index = userTextRules.indexOf(rule);
              if (index >= 0) userTextRules.splice(index, 1);
            };
          },
        },
      },
    ],
  ]);
  function getService(name) {
    if (services.has(name)) return services.get(name);
    if (name === 'slots') return slotsService;
    if (name === 'locale') return localeService;
    if (name === 'remote') {
      return haCtx.remote && haCtx.remote.pluginManager ? haCtx.remote : dshRemoteService;
    }
    if (name === 'sidebarRight') return haCtx.sidebarRight || inertService('sidebarRight');
    if (name === 'modelDirectories') return haCtx.modelDirectories || inertService('modelDirectories');
    if (name === 'React') return React;
    if (name === 'plugin') return pluginInfo;
    return inertService(name);
  }

  // ---- module table for the lazy-CJS factory ----------------------
  const moduleCache = new Map();
  function genericModule(name) {
    const cache = new Map();
    const call = function dshShimExport() {
      const first = arguments[0];
      if (typeof first === 'function') return undefined;
      if (first && typeof first === 'object' && 'children' in first) return first.children ?? null;
      return null;
    };
    let proxy;
    proxy = new Proxy(call, {
      get(_target, property) {
        if (property === '__esModule') return true;
        if (property === 'default') return proxy;
        if (property === 'then') return undefined;
        if (typeof property !== 'string') return undefined;
        if (!cache.has(property)) cache.set(property, genericModule(`${name}.${property}`));
        return cache.get(property);
      },
      apply() {
        return call.apply(null, arguments);
      },
    });
    return proxy;
  }
  function resolveModule(id) {
    if (moduleCache.has(id)) return moduleCache.get(id);
    let mod;
    try {
      if (id === 'react') mod = React;
      else if (id === 'react/jsx-runtime' || id === 'react/jsx-dev-runtime') mod = jsxRuntime;
      else if (id === 'react-dom') mod = reactDomModule;
      else if (id === 'react-dom/client') mod = { ...reactDomModule, createRoot: () => ({ render: noop, unmount: noop }) };
      else if (id === '@deepseek-ai/dsh-client-ui-slots/client' || id.startsWith('@deepseek-ai/dsh-client-ui-slots/')) mod = slotsModule;
      else if (id === '@deepseek-ai/dsh-client-ui-primitives/client' || id.startsWith('@deepseek-ai/dsh-client-ui-primitives/')) mod = primitivesModule;
      else if (id === '@deepseek-ai/dsh-client-store' || id.startsWith('@deepseek-ai/dsh-client-store/')) mod = storeModule;
      else if (id === '@deepseek-ai/cordis') mod = { Context: function Context() {}, Service: class Service {} };
      else {
        missingModules.add(id);
        warn(
          `module ${JSON.stringify(id)} is not bundled with H-Agent; ` +
            'using an inert compatibility proxy (imports resolve, UI parts that depend on DSH internals stay inert)',
        );
        mod = genericModule(id);
      }
    } catch (error) {
      missingModules.add(id);
      mod = genericModule(id);
    }
    moduleCache.set(id, mod);
    return mod;
  }

  // ---- slot registry ---------------------------------------------
  const registry = new Map();
  const listeners = new Map();
  const slotVersions = new Map();
  let sequence = 0;
  let settingsSectionRegistered = false;

  function entriesOf(name) {
    const list = registry.get(name);
    if (!list || list.length === 0) return [];
    return [...list].sort((a, b) => {
      const ao = Number(a.options.order ?? 0) || 0;
      const bo = Number(b.options.order ?? 0) || 0;
      if (ao !== bo) return ao - bo;
      const ap = Number(a.options.priority ?? 0) || 0;
      const bp = Number(b.options.priority ?? 0) || 0;
      if (ap !== bp) return ap - bp;
      return a.seq - b.seq;
    });
  }

  function notify(name) {
    slotVersions.set(name, (slotVersions.get(name) || 0) + 1);
    const direct = listeners.get(name);
    if (direct) {
      for (const listener of [...direct]) {
        try {
          listener();
        } catch (error) {
          warn('slot listener failed', error);
        }
      }
    }
  }

  function normalizeDisposer(value) {
    if (typeof value === 'function') return value;
    if (Array.isArray(value)) {
      const items = value.map(normalizeDisposer).filter(Boolean);
      return () => {
        for (const item of items.reverse()) {
          try {
            item();
          } catch {
            // ignore
          }
        }
      };
    }
    if (value && typeof value === 'object') {
      if (typeof value.next === 'function') {
        const disposers = [];
        try {
          let guard = 0;
          let step = value.next();
          while (!step.done && guard < 5000) {
            const item = normalizeDisposer(step.value);
            if (item) disposers.push(item);
            guard += 1;
            step = value.next();
          }
        } catch (error) {
          diagnostics.errors.push(`generator: ${error && error.message ? error.message : error}`);
        }
        return normalizeDisposer(disposers);
      }
      if (typeof value.dispose === 'function') {
        return () => {
          try {
            value.dispose();
          } catch {
            // ignore
          }
        };
      }
    }
    return null;
  }

  // DSH loader bundles read the global `window.__ModuleLoader__` object. When
  // several adapters activate in parallel (H-Agent imports every plugin client
  // at once), their capture/restore windows overlap and one bundle can run after
  // another adapter already deleted the loader. Serialize loader-mode bundle
  // evaluation through a shared per-page promise chain.
  async function withModuleLoaderLock(run) {
    const key = '__H_AGENT_DSH_MODULE_LOADER_LOCK__';
    const previous = globalThis[key] || Promise.resolve();
    let release;
    const current = new Promise((resolve) => {
      release = resolve;
    });
    const chained = previous.then(() => current);
    globalThis[key] = chained;
    await previous;
    try {
      return await run();
    } finally {
      release();
      chained.then(() => {
        if (globalThis[key] === chained) delete globalThis[key];
      });
    }
  }

  function runSetup(value) {
    const disposer = normalizeDisposer(value);
    if (disposer) cleanups.push(disposer);
    return value;
  }

  const dshCtx = new Proxy(function dshContext() {}, {
    get(_target, property) {
      if (property === 'slots') return slotsService;
      if (property === 'locale') return localeService;
      if (property === 'effect') {
        return (execute, label) => {
          try {
            return runSetup(execute());
          } catch (error) {
            diagnostics.errors.push(`effect ${label || ''}: ${error && error.message ? error.message : error}`);
            warn(`effect ${label || ''} failed`, error);
            return undefined;
          }
        };
      }
      if (property === 'on') return (name, listener) => onLocalEvent(String(name), listener);
      if (property === 'emit') return (name, payload) => emitLocalEvent(String(name), payload);
      if (property === 'get') return (name) => getService(String(name));
      if (property === 'provide') {
        return provideService;
      }
      if (property === 'inject') {
        return (_deps, callback) => {
          if (typeof callback === 'function') {
            try {
              return runSetup(callback(dshCtx));
            } catch (error) {
              diagnostics.errors.push(`inject: ${error && error.message ? error.message : error}`);
            }
          }
          return noop;
        };
      }
      if (property === 'logger' || property === 'console') return console;
      if (property === 'config') return {};
      if (property === 'plugin') return pluginInfo;
      if (property === 'React') return React;
      if (property === 'then') return undefined;
      if (typeof property !== 'string') return undefined;
      return getService(property);
    },
    has() {
      return true;
    },
    set(_target, property, value) {
      if (typeof property === 'string') services.set(property, value);
      return true;
    },
  });

  // ---- entry props and H-Agent slot mapping ----------------------
  function safeHook(selector, fallback) {
    if (typeof selector !== 'function') return fallback;
    try {
      return selector(fallback);
    } catch {
      return undefined;
    }
  }

  function makeSelectorHook(source) {
    return function useStore(selector) {
      const select = typeof selector === 'function' ? selector : (value) => value;
      const isStore = source && typeof source.getSnapshot === 'function' && typeof source.subscribe === 'function';
      if (!isStore) return safeHook(selector, source);
      if (typeof React.useSyncExternalStore === 'function') {
        return React.useSyncExternalStore(
          (listener) => source.subscribe(listener),
          () => select(source.getSnapshot()),
          () => select(source.getSnapshot()),
        );
      }
      return select(source.getSnapshot());
    };
  }

  function storeInstanceOf(record) {
    const store = record && record.options ? record.options.store : null;
    if (!store) return null;
    if (typeof store.create === 'function') {
      if (!record.storeInstance) record.storeInstance = store.create();
      return record.storeInstance;
    }
    return store;
  }

  // DSH's page props expose a document-portal component used by overlay UIs
  // (plugin-manager registry pickers, modals inside slots). A `display:contents`
  // wrapper keeps fixed/anchor-positioned children in the page flow while still
  // forwarding capture-phase key handlers such as Escape.
  function DocumentPortal(props) {
    const p = props || {};
    return React.createElement(
      'div',
      {
        className: 'dsh-shim-portal',
        style: { display: 'contents' },
        onKeyDownCapture: p.onKeyDownCapture,
        onKeyDown: p.onKeyDown,
        onClick: p.onClick,
      },
      p.children,
    );
  }

  function entryProps(record, ownerProps) {
    const opts = record.options || {};
    const storeInstance = storeInstanceOf(record);
    const storeActions = storeInstance && storeInstance.actions ? storeInstance.actions : undefined;
    let injected = {};
    if (typeof opts.inject === 'function') {
      try {
        injected = opts.inject(storeActions) || {};
      } catch (error) {
        diagnostics.errors.push(`slot ${record.name} inject: ${error && error.message ? error.message : error}`);
      }
    } else if (opts.inject && typeof opts.inject === 'object') {
      injected = opts.inject;
    }
    const standard = {
      renderSlot: (key, props, options) => renderSlotEntries(key, props || {}, options || {}),
      renderSlotChain: (key, props, options) => renderSlotEntries(key, props || {}, options || {}),
      renderFactorySlot: (key, props, options) => renderSlotEntries(key, props || {}, options || {}),
      useSession: (selector) => safeHook(selector, {}),
      useSessions: (selector) => safeHook(selector, []),
      useSessionStatus: (selector) => safeHook(selector, {}),
      useSessionRetainInfo: (selector) => safeHook(selector, {}),
      useSessionAccess: () => true,
      useWorkspaces: (selector) => safeHook(selector, []),
      useWorkspaceAccess: () => true,
      useRemoteAccess: () => true,
      usePanelInfo: (selector) => safeHook(selector, { activePanelId: '', panels: [] }),
      usePanels: (selector) => safeHook(selector, []),
      useEntryPins: (selector) => safeHook(selector, []),
      useEntryActions: (selector) => safeHook(selector, false),
      useShortcuts: (selector) => safeHook(selector, []),
      useDocumentPortal: () => DocumentPortal,
      useDocumentViewport: () => ({}),
      useMediaQuery: () => false,
      useMobile: () => false,
      useTheme: (selector) => safeHook(selector, {}),
      useProjection: (selector) => safeHook(selector, undefined),
      useAccess: () => true,
      useConversation: (selector) => safeHook(selector, {}),
      useInput: (selector) => safeHook(selector, {}),
      inputActions: lazyInertService('inputActions'),
      useChat: (selector) => safeHook(selector, {}),
      useTrajectory: (selector) => safeHook(selector, []),
      toggleSidebar: noop,
      startSession: noop,
      selectPanel: noop,
      trackEntryClick: noop,
      wide: true,
      collapsed: false,
    };
    const props = { ...standard, ...(ownerProps || {}), ...(typeof injected === 'object' && injected ? injected : {}) };
    if (injected && injected.hooks && typeof injected.hooks === 'object') {
      for (const [name, source] of Object.entries(injected.hooks)) {
        const propName = name.startsWith('use') ? name : `use${name.charAt(0).toUpperCase()}${name.slice(1)}`;
        props[propName] = makeSelectorHook(source);
      }
    }
    if (storeInstance) {
      props.useStore = makeSelectorHook(storeInstance);
      if (storeActions) props.actions = storeActions;
    } else if (opts.store) {
      props.useStore = makeSelectorHook(opts.store);
    }
    if (typeof opts.locale === 'string' && opts.locale.trim() !== '') {
      const ns = opts.locale.trim();
      props.t = (key, params) => localeService.t(ns, key, params);
    }
    return props;
  }

  class SlotBoundary extends React.Component {
    constructor(props) {
      super(props);
      this.state = { failed: false };
    }
    static getDerivedStateFromError() {
      return { failed: true };
    }
    componentDidCatch(error) {
      const entry = this.props.entry ? `:${this.props.entry}` : '';
      const where = `${this.props.slot || ''}${entry}`;
      diagnostics.errors.push(`render ${where}: ${error && error.message ? error.message : error}`);
      warn(`slot component failed in ${where}`, error);
    }
    render() {
      return this.state.failed ? null : this.props.children;
    }
  }

  function renderRecord(record, ownerProps) {
    if (!record || record.disposed) return null;
    const component = record.component;
    if (component === null || component === undefined) return null;
    const props = entryProps(record, ownerProps);
    let element;
    try {
      if (typeof component === 'function' || (typeof component === 'object' && component !== null && component.$$typeof)) {
        element = React.createElement(component, props);
      } else {
        element = component;
      }
    } catch (error) {
      diagnostics.errors.push(`create ${record.name}: ${error && error.message ? error.message : error}`);
      return null;
    }
    return React.createElement(
      SlotBoundary,
      {
        key: `${record.seq}`,
        slot: record.name,
        entry: record.options && record.options.id !== undefined ? String(record.options.id) : '',
      },
      element,
    );
  }

  function renderSlotEntries(name, ownerProps, options) {
    let entries = entriesOf(name);
    if (options && options.only !== undefined && options.only !== null) {
      entries = entries.filter(
        (record) => record.options.id === options.only || record.options.key === options.only,
      );
    }
    if (entries.length === 0) return options && options.fallback !== undefined ? options.fallback : null;
    return React.createElement(
      React.Fragment || Fragment,
      null,
      entries.map((record) => renderRecord(record, ownerProps)),
    );
  }

  function mappedRender(record, extraProps) {
    return (props) => {
      if (!record || record.disposed) return null;
      const owner = { ...(extraProps || {}), ...(props || {}) };
      if (record.name === 'plugins.detail.actions' || record.name === 'plugins.detail.badge' || record.name === 'plugins.detail.section') {
        const pkg = pluginInfo.name || pluginInfo.id || DSH_PACKAGE_NAME;
        owner.subject = owner.subject || { kind: 'bundle', pkg };
      }
      if (record.name === 'plugins.detail.badge' || record.name === 'plugins.detail.actions' || record.name === 'plugins.detail.section') {
        owner.plugin = owner.plugin || pluginInfo;
      }
      return renderRecord(record, owner);
    };
  }

  function labelForRecord(record, fallback) {
    const opts = record.options || {};
    const label =
      resolveSlotLabel(opts.label, localeService.getLocale()) ||
      resolveSlotLabel(opts.title, localeService.getLocale()) ||
      (typeof opts.id === 'string' ? opts.id : '') ||
      (typeof opts.key === 'string' ? opts.key : '') ||
      fallback ||
      'DSH';
    return String(label);
  }

  function registerHa(record, slot, contribution) {
    try {
      const dispose = haCtx.registerSlot(slot, contribution);
      if (typeof dispose === 'function') record.haDisposers.push(dispose);
    } catch (error) {
      diagnostics.errors.push(`registerSlot ${slot}: ${error && error.message ? error.message : error}`);
      warn(`could not map DSH slot ${record.name} -> ${slot}`, error);
    }
  }

  function ensureSettingsSection() {
    if (settingsSectionRegistered) return;
    settingsSectionRegistered = true;
    try {
      const dispose = haCtx.registerSlot('settings.section', {
        id: 'dsh-settings',
        label: pluginInfo.name || pluginInfo.id || 'DSH Settings',
        lead: 'Settings contributed by an imported DSH plugin',
        order: 900,
        render: () =>
          React.createElement(
            'div',
            { className: 'dsh-client-settings', 'data-dsh-client-root': '' },
            renderSettingsRows(),
          ),
      });
      if (typeof dispose === 'function') cleanups.push(dispose);
    } catch (error) {
      diagnostics.errors.push(`settings.section: ${error && error.message ? error.message : error}`);
    }
  }

  function settingsRowEntries() {
    const rows = [];
    for (const [name, list] of registry.entries()) {
      if (name === 'settings.general.item' || /^settings\.general\.group\.[^.]+\.item$/.test(name)) {
        rows.push(...list);
      }
    }
    return rows.sort((a, b) => {
      const ao = Number(a.options.order ?? 0) || 0;
      const bo = Number(b.options.order ?? 0) || 0;
      if (ao !== bo) return ao - bo;
      return a.seq - b.seq;
    });
  }

  function renderSettingsRows() {
    const rows = settingsRowEntries();
    return rows.map((record) =>
      renderRecord(record, {
        subject: { kind: 'bundle', pkg: pluginInfo.name || pluginInfo.id || DSH_PACKAGE_NAME },
      }),
    );
  }

  function collectUserTextNodes(text) {
    const rules = userTextRules
      .filter((rule) => rule && typeof rule.match === 'function')
      .slice()
      .sort((a, b) => (Number(a.order ?? 0) || 0) - (Number(b.order ?? 0) || 0));
    const nodes = [];
    let from = 0;
    while (from < text.length) {
      let best = null;
      for (const rule of rules) {
        let match;
        try {
          match = rule.match(text, from);
        } catch (error) {
          diagnostics.errors.push(`uiConversation.userText rule: ${error && error.message ? error.message : error}`);
          continue;
        }
        if (!match || typeof match !== 'object') continue;
        const start = Number(match.start);
        const end = Number(match.end);
        if (!Number.isFinite(start) || !Number.isFinite(end) || start < from || end <= start || end > text.length) continue;
        if (
          !best ||
          start < best.start ||
          (start === best.start && (Number(rule.order ?? 0) || 0) < (Number(best.rule.order ?? 0) || 0))
        ) {
          best = { id: String(match.id ?? rule.id ?? ''), start, end, data: match.data || {}, rule };
        }
      }
      if (!best) break;
      nodes.push(best);
      from = best.end;
    }
    return nodes;
  }

  function renderDshUserText(props) {
    const text = props && typeof props.text === 'string' ? props.text : '';
    const records = entriesOf('conversation.user.text.node')
      .filter((candidate) => candidate && !candidate.disposed)
      .slice()
      .sort(
        (a, b) =>
          (Number(b.options.priority ?? 0) || 0) - (Number(a.options.priority ?? 0) || 0) || a.seq - b.seq,
      );
    const nodes = collectUserTextNodes(text);
    if (nodes.length === 0 || records.length === 0) return React.createElement(Fragment, null, text);
    const children = [];
    let cursor = 0;
    for (const item of nodes) {
      if (item.start > cursor) children.push(text.slice(cursor, item.start));
      const raw = text.slice(item.start, item.end);
      const candidate = records.find((record) => {
        const key = record.options.key ?? record.options.id;
        return key === undefined || String(key) === item.id;
      });
      if (candidate) {
        children.push(
          renderRecord(candidate, {
            node: { id: item.id, start: item.start, end: item.end, data: item.data },
            raw,
          }),
        );
      } else {
        children.push(raw);
      }
      cursor = item.end;
    }
    if (cursor < text.length) children.push(text.slice(cursor));
    return React.createElement(Fragment, null, ...children);
  }

  function registerMappedSlot(record) {
    const name = record.name;
    const opts = record.options || {};
    const entryId = String(opts.id ?? opts.key ?? `dsh-${record.seq}`);
    const order = Number(opts.order ?? 0) || 0;

    if (name === 'conversation.user.text.node') {
      const priority = Number(opts.priority ?? 0) || 0;
      registerHa(record, 'conversation.user.text', {
        id: `dsh-${name}-${entryId}`,
        label: labelForRecord(record, entryId),
        order: -priority,
        render: (props) => renderDshUserText(props || {}),
      });
      return;
    }

    if (name === 'sidebar.panellist') {
      const pageId = String(opts.id ?? opts.key ?? entryId);
      registerHa(record, 'page', {
        id: `dsh-panel-${pageId}`,
        label: labelForRecord(record, pageId),
        order,
        page: pageId,
        render: (props) => {
          const mains = entriesOf('main').filter((candidate) => {
            const key = candidate.options.key ?? candidate.options.id;
            return key === pageId;
          });
          const target = mains.length > 0 ? mains[mains.length - 1] : null;
          if (target) return renderRecord(target, { wide: true, ...(props || {}) });
          return renderRecord(record, { wide: true, ...(props || {}) });
        },
      });
      return;
    }

    if (name === 'main') {
      const key = String(opts.key ?? opts.id ?? entryId);
      const panels = entriesOf('sidebar.panellist');
      const hasPanel = panels.some((candidate) => String(candidate.options.id ?? candidate.options.key) === key);
      if (hasPanel) return;
      registerHa(record, 'page', {
        id: `dsh-panel-${key}`,
        label: labelForRecord(record, key),
        order,
        page: key,
        render: (props) => renderRecord(record, { wide: true, ...(props || {}) }),
      });
      return;
    }

    if (name === 'plugins.detail.actions' || name === 'plugins.detail.badge' || name === 'plugins.detail.section') {
      registerHa(record, 'plugins.item', {
        id: `dsh-${name}-${entryId}`,
        order,
        render: mappedRender(record, {}),
      });
      return;
    }

    if (name === 'settings.general.item' || /^settings\.general\.group\.[^.]+\.item$/.test(name)) {
      ensureSettingsSection();
      return;
    }

    if (name === 'settings.general.group') {
      return;
    }

    if (STRUCTURAL_DSH_SLOTS.has(name)) {
      // Structural/owner slots that only make sense inside DSH's own shell.
      if (!structuralSlots.has(name)) {
        structuralSlots.add(name);
        diagnostics.structuralSlots.push(name);
        warn(
          `DSH structural slot ${JSON.stringify(name)} is kept for renderSlot only (no H-Agent shell equivalent)`,
        );
      }
      return;
    }

    if (H_AGENT_SLOTS.has(name)) {
      const contribution = {
        id: entryId,
        label: labelForRecord(record, entryId),
        title: labelForRecord(record, entryId),
        order,
        render: mappedRender(record, {}),
      };
      if (typeof opts.lead === 'string') contribution.lead = opts.lead;
      if (typeof opts.group === 'string') contribution.group = opts.group;
      if (opts.icon !== undefined) contribution.icon = opts.icon;
      if (typeof opts.page === 'string') contribution.page = opts.page;
      if (typeof opts.tool === 'string') contribution.tool = opts.tool;
      registerHa(record, name, contribution);
      return;
    }

    const mapped = DIRECT_DSH_SLOTS[name];
    if (mapped && H_AGENT_SLOTS.has(mapped)) {
      const contribution = {
        id: `dsh-${name}-${entryId}`,
        label: labelForRecord(record, entryId),
        title: labelForRecord(record, entryId),
        order,
        render: mappedRender(record, {}),
      };
      registerHa(record, mapped, contribution);
      return;
    }

    // Unknown DSH slot: keep it in the local registry (owner components can
    // still render it via renderSlot) and record the gap for diagnostics.
    if (!unmappedSlots.has(name)) {
      unmappedSlots.add(name);
      diagnostics.unmappedSlots.push(name);
      warn(
        `DSH slot ${JSON.stringify(name)} has no H-Agent slot mapping; ` +
          'its component stays registered for DSH-internal renderSlot use only',
      );
    }
  }

  function disposeRecord(record) {
    if (record.disposed) return;
    record.disposed = true;
    const list = registry.get(record.name);
    if (list) {
      const index = list.indexOf(record);
      if (index >= 0) list.splice(index, 1);
      if (list.length === 0) registry.delete(record.name);
    }
    for (const dispose of record.haDisposers.splice(0).reverse()) {
      try {
        dispose();
      } catch {
        // ignore
      }
    }
    notify(record.name);
  }

  function registerSlot(options, component, module) {
    let opts = options;
    if (typeof opts === 'string') opts = { name: opts };
    if (!opts || typeof opts !== 'object') opts = {};
    const name = String(opts.name ?? opts.slot ?? '').trim();
    if (!name) {
      warn('ctx.slots.register called without a slot name');
      return noop;
    }
    const record = { name, options: opts, component, module: module || null, seq: ++sequence, disposed: false, haDisposers: [] };
    const list = registry.get(name) || [];
    list.push(record);
    registry.set(name, list);
    notify(name);
    registerMappedSlot(record);
    return () => disposeRecord(record);
  }

  function injectSlot(key, callback) {
    const slotKey = String(key || '');
    if (typeof callback !== 'function') return noop;
    let active = true;
    const localDisposers = [];
    try {
      const result = callback();
      const disposer = normalizeDisposer(result);
      if (disposer) localDisposers.push(disposer);
    } catch (error) {
      diagnostics.errors.push(`slots.inject ${slotKey}: ${error && error.message ? error.message : error}`);
      warn(`slots.inject ${slotKey} failed`, error);
    }
    return () => {
      if (!active) return;
      active = false;
      for (const dispose of localDisposers.reverse()) {
        try {
          dispose();
        } catch {
          // ignore
        }
      }
    };
  }

  Object.assign(slotsService, { register: registerSlot, inject: injectSlot });

  // ---- styles and bundle loading ---------------------------------
  function injectStyle(key, text) {
    if (typeof document === 'undefined' || typeof text !== 'string' || text.trim() === '') return;
    const style = document.createElement('style');
    style.dataset.dshClient = DSH_PACKAGE_NAME;
    style.dataset.dshSheet = key;
    style.textContent = text;
    document.head.appendChild(style);
    const remove = () => style.remove();
    cleanups.push(remove);
  }

  function applyMetaStyles(meta) {
    if (!meta || typeof meta !== 'object') return;
    const sheets = meta.stylesheets;
    if (!sheets || typeof sheets !== 'object') return;
    for (const [key, sheet] of Object.entries(sheets)) {
      try {
        let text = '';
        if (typeof sheet === 'string') text = sheet;
        else if (sheet && typeof sheet.text === 'function') text = sheet.text({});
        else if (sheet && typeof sheet.text === 'string') text = sheet.text;
        injectStyle(key, text);
      } catch (error) {
        diagnostics.errors.push(`style ${key}: ${error && error.message ? error.message : error}`);
      }
    }
  }

  function loadScript(src) {
    return new Promise((resolve, reject) => {
      if (typeof document === 'undefined') {
        reject(new Error('document is unavailable'));
        return;
      }
      const script = document.createElement('script');
      script.src = src;
      script.async = true;
      script.dataset.dshClient = DSH_PACKAGE_NAME;
      script.onload = () => {
        script.remove();
        resolve();
      };
      script.onerror = () => {
        script.remove();
        reject(new Error(`failed to load DSH client bundle ${src}`));
      };
      document.head.appendChild(script);
    });
  }

  function disposeAll() {
    if (disposed) return;
    disposed = true;
    for (const list of [...registry.values()]) {
      for (const record of [...list]) disposeRecord(record);
    }
    for (const cleanup of cleanups.reverse()) {
      try {
        cleanup();
      } catch {
        // ignore cleanup failures
      }
    }
    cleanups.length = 0;
    remoteEventListeners.clear();
    localEventListeners.clear();
    try {
      const key = pluginInfo.id || DSH_PACKAGE_NAME;
      if (globalThis.__H_AGENT_DSH_CLIENT__) delete globalThis.__H_AGENT_DSH_CLIENT__[key];
      const esmModules = globalThis.__H_AGENT_DSH_ESM_MODULES__;
      if (esmModules && typeof esmModules.get === 'function' && esmModules.get(DSH_PACKAGE_NAME) === resolveModule) {
        esmModules.delete(DSH_PACKAGE_NAME);
      }
    } catch {
      // ignore
    }
  }

  try {
    injectStyle('@h-agent/base-theme', BASE_THEME_CSS);
    let loadedModule;
    if (DSH_BUNDLE_MODE === 'esm') {
      // Generated ESM shims resolve bare specifiers (`react`,
      // `@deepseek-ai/...`) through this per-package resolver table.
      try {
        const esmModules = (globalThis.__H_AGENT_DSH_ESM_MODULES__ =
          globalThis.__H_AGENT_DSH_ESM_MODULES__ || new Map());
        esmModules.set(DSH_PACKAGE_NAME, resolveModule);
      } catch {
        // non-extensible global; the import below reports the real failure
      }
      loadedModule = await import(new URL('./h-agent-dsh-bundle.js', import.meta.url).href);
    } else {
      loadedModule = await withModuleLoaderLock(async () => {
        const previous = typeof window !== 'undefined' ? window.__ModuleLoader__ : undefined;
        const captured = [];
        const collector = {
          load(entry) {
            captured.push(entry);
            if (previous && previous !== collector && typeof previous.load === 'function') {
              try {
                previous.load(entry);
              } catch {
                // previous loader is not ours to repair
              }
            }
          },
        };
        if (typeof window !== 'undefined') window.__ModuleLoader__ = collector;
        try {
          await loadScript(new URL('./h-agent-dsh-bundle.js', import.meta.url).href);
        } finally {
          if (typeof window !== 'undefined') {
            if (previous === undefined) {
              try {
                delete window.__ModuleLoader__;
              } catch {
                window.__ModuleLoader__ = undefined;
              }
            } else {
              window.__ModuleLoader__ = previous;
            }
          }
        }
        const entry =
          captured.find((candidate) => candidate && candidate.id === DSH_PACKAGE_NAME) ||
          captured[captured.length - 1];
        if (!entry || typeof entry.factory !== 'function') {
          throw new Error(
            `DSH client bundle did not register a lazy-CJS factory for ${DSH_PACKAGE_NAME}`,
          );
        }
        const meta = typeof entry.meta === 'function' ? entry.meta() : entry.meta;
        applyMetaStyles(meta);
        return entry.factory(resolveModule);
      });
    }

    if (DSH_BUNDLE_MODE === 'esm' && loadedModule && typeof loadedModule.meta === 'function') {
      applyMetaStyles(loadedModule.meta());
    }
    const candidate =
      loadedModule && typeof loadedModule.apply === 'function'
        ? loadedModule
        : loadedModule && loadedModule.default && typeof loadedModule.default.apply === 'function'
          ? loadedModule.default
          : loadedModule;
    const apply = candidate && typeof candidate.apply === 'function' ? candidate.apply : candidate && typeof candidate.default === 'function' ? candidate.default : typeof candidate === 'function' ? candidate : null;
    if (typeof apply !== 'function') {
      throw new Error(`DSH client bundle ${DSH_PACKAGE_NAME} exports no apply(ctx) function`);
    }

    const result = apply.call(candidate, dshCtx, {});
    if (result && typeof result.then === 'function') await result;

    try {
      const key = pluginInfo.id || DSH_PACKAGE_NAME;
      const store = (globalThis.__H_AGENT_DSH_CLIENT__ = globalThis.__H_AGENT_DSH_CLIENT__ || {});
      store[key] = {
        package: DSH_PACKAGE_NAME,
        plugin: key,
        get unmappedSlots() {
          return [...diagnostics.unmappedSlots];
        },
        get structuralSlots() {
          return [...structuralSlots];
        },
        get missingModules() {
          return [...diagnostics.missingModules];
        },
        get inertServices() {
          return [...inertServices];
        },
        get inertServiceCalls() {
          return [...inertServiceCalls];
        },
        errors: diagnostics.errors,
      };
    } catch {
      // diagnostics are best-effort
    }
    diagnostics.unmappedSlots = [...unmappedSlots];
    diagnostics.structuralSlots = [...structuralSlots];
    diagnostics.missingModules = [...missingModules];
    diagnostics.inertServices = [...inertServices];
    diagnostics.inertServiceCalls = [...inertServiceCalls];
    if (
      diagnostics.unmappedSlots.length > 0 ||
      diagnostics.missingModules.length > 0 ||
      diagnostics.inertServices.length > 0
    ) {
      warn('DSH client adapter diagnostics', diagnostics);
    }
    haCtx.effect(() => () => disposeAll(), 'dsh-client');
  } catch (error) {
    disposeAll();
    throw error;
  }
}

export default activate;
