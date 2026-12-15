import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { AppErrorBoundary } from './components/frame/AppErrorBoundary';
import { getLocale, loadEnglish } from './i18n';
import { themeStore } from './state/preferences/theme';
import { installRuntimeDiagnostics } from './state/app/runtimeDiagnostics';
// 展示字体走系统衬线（Georgia / Palatino / 宋体），不把 Web Font 塞进首屏。
import './styles/base/tokens.css';
import './styles.css';
// 字号接线：放在 styles.css 之后，用 --haijiawe-font-size-* 覆盖主要文字表面。
// 覆盖了哪些、没覆盖哪些写在文件头（settings 那一轮实测的清单）。
import './styles/base/typography.css';
// composer/状态栏/工具面板的版式修复：必须排在 styles.css 之后才能覆盖它。
// 放在组件里 import 会排在 styles.css 之前（main.tsx 第 3 行先求值 App），覆盖会静默失效。
import './styles/chat/composer.css';
// 中列阅读列：748px 居中、去行分隔线、分级行距、调试标记只在详细档。
// 同样必须排在 styles.css 之后。
import './styles/chat/chat.css';
// DSH 切片令牌桥：必须在 tokens.css 之后、且晚于 chat.css，覆盖才生效。
import './styles/chat/chat-bridge.css';
// 方案 C「双区工坊」：最后加载，统一纸面、窄对话列、右栏画布与新会话/设置页。
// 只覆盖视觉与版式，不改事件协议、停靠语义与审批逻辑。
import './styles/base/studio.css';
// 单任务协作的任务栏：目标、当前动作、计划进度与改动摘要。最后加载，
// 继续用 studio.css 的纸面与令牌，不另起一套配色。
import './styles/shell/taskbar.css';
// 「操作台」视觉层：基础件、深林导航、暖纸中列、内联执行与各页的最终外观。
// 必须在 studio.css / taskbar.css 之后，才能覆盖旧版纸面与控件尺寸。
import './styles/base/console.css';
// 字体与 Morrow 样式不再进首屏：它们只服务 #/morrow 预览和生产壳里按需打开的
// 三个工具面板，统一由 morrow.css 带进对应的懒加载块。首屏少一份 39 KB 的
// 作用域 CSS 与四套 @font-face 声明，Morrow 打开时再付这笔钱。

// 首帧之前把亮/暗与字号落到 <html>，避免先闪一帧错误的主题。
themeStore();
installRuntimeDiagnostics();

// 英文表是独立 chunk（i18n.ts 里 loadEnglish）：存下来的语言是 en 时，必须先把它
// 取回来再渲染，否则第一帧走 ZH 回退、界面上一闪中文。中文用户完全不会请求这个 chunk。
if (getLocale() === 'en') await loadEnglish();

const root = document.getElementById('root');
if (root === null) throw new Error('#root is missing from index.html');

createRoot(root).render(
  <StrictMode>
    <AppErrorBoundary>
      <App />
    </AppErrorBoundary>
  </StrictMode>,
);