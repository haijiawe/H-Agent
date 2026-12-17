// h 重写的 DSH primitives（用户已授权重构）。DSH 只随包发布了消费方，
// primitive 的实现藏在 GUI bundle 里；这里按调用点的 props 形状重写，视觉走
// primitives.module.css 的令牌。MarkdownText 复用 h 自己的零依赖 markdown
// 解析器，只把 DSH 的 fence 工具条标签接进去——不引第二个解析器、不加 npm 依赖。
import { memo, useEffect, useRef, useState, type HTMLAttributes, type MutableRefObject, type ReactNode } from 'react';
import { Markdown, type FenceLabels } from '../../../components/ui/Markdown';
import css from './primitives.module.css';

export interface MarkdownLabels {
  code: {
    copyLabel: string;
    copiedLabel: string;
    toolbarLabels: { codeLabel: string; wrapLabel: string; unwrapLabel: string };
  };
  footnotes: string;
}

/** 散文里的文件 mention；h 还没有 mention 通路，组件只透传不消费。 */
export type MarkdownFileMentions = Readonly<Record<string, unknown>>;

export interface MarkdownPathImages {
  resolve: (value: string) => string | undefined;
}

export interface MarkdownTextProps {
  text: string;
  streaming?: boolean;
  labels?: MarkdownLabels;
  fileMentions?: MarkdownFileMentions;
  pathImages?: MarkdownPathImages;
  textInteractionSource?: boolean;
  /** 'compact' 用于推理这类次要正文（原件用更小的字号与更紧的行距）。 */
  variant?: 'compact' | 'default';
}

export const MarkdownText = memo(function MarkdownText({ text, streaming, labels }: MarkdownTextProps) {
  const fenceLabels: FenceLabels | undefined = labels
    ? {
        copyLabel: labels.code.copyLabel,
        copiedLabel: labels.code.copiedLabel,
        codeLabel: labels.code.toolbarLabels.codeLabel,
        wrapLabel: labels.code.toolbarLabels.wrapLabel,
        unwrapLabel: labels.code.toolbarLabels.unwrapLabel,
      }
    : undefined;
  return (
    <div className={css.markdownText} data-streaming={streaming ? 'true' : undefined}>
      <Markdown text={text} fenceLabels={fenceLabels} />
    </div>
  );
});

export interface JsonBlockProps {
  label: string;
  payload: unknown;
  truncatedLabel: (total: number) => string;
}

const JSON_LIMIT = 4000;

export const JsonBlock = memo(function JsonBlock({ label, payload, truncatedLabel }: JsonBlockProps) {
  let text: string;
  try {
    text = JSON.stringify(payload, null, 2) ?? String(payload);
  } catch {
    text = String(payload);
  }
  const truncated = text.length > JSON_LIMIT;
  return (
    <details className={css.json}>
      <summary>{label}</summary>
      <pre className={css.jsonPre}>{truncated ? text.slice(0, JSON_LIMIT) : text}</pre>
      {truncated && <span className={css.jsonTrunc}>{truncatedLabel(text.length)}</span>}
    </details>
  );
});

export const TextShimmer = memo(function TextShimmer({
  children, active, className,
}: {
  children: ReactNode;
  /** false 时只静态显示文字（运行时钟 holding 状态用）。 */
  active?: boolean;
  className?: string;
}) {
  const cls = className === undefined ? css.shimmer : `${css.shimmer} ${className}`;
  return <span className={cls} data-active={active === false ? 'false' : undefined}>{children}</span>;
});

export interface StateDotProps extends Record<string, unknown> {
  state?: string;
  label?: string;
  className?: string;
}

/** 状态点：原件用它表示「进行中/完成/中断」。这里只画一个圆点，颜色交给 CSS。 */
export const StateDot = memo(function StateDot({ state, className }: StateDotProps) {
  return <span className={className} data-state={state} role="img" aria-label={state} />;
});

/** 引用图标：上下文注入行用它在标题前画一个文件引用。 */
export function ReferenceIconRegular({ size, className }: IconProps = {}) {
  return <Icon className={className} size={size} d="M4 1h5l3 3v9H4z M9 1v3h3" />;
}

export interface ToastProps extends Record<string, unknown> {
  tone?: 'info' | 'warn' | 'error';
  /** 正文；原件也接受 text（配额提示直接给字符串）。 */
  children?: ReactNode;
  text?: ReactNode;
  icon?: ReactNode;
  onClose?: () => void;
  /** 提示自行消失时的回调；这里不自动消失，只在关闭按钮上用它。 */
  onDone?: () => void;
}

/** 轻提示：原件的 Toast 有过场动画与自动消失；这里只保证它出现在该出现的地方。 */
export const Toast = memo(function Toast({ tone, children, text, icon, onDone, onClose }: ToastProps) {
  const close = onDone ?? onClose;
  return (
    <div role="status" data-tone={tone} className={css.toast}>
      {icon}
      {children ?? text}
      {close === undefined ? null : <button type="button" onClick={close}>×</button>}
    </div>
  );
});

export interface DisclosureRowProps extends Record<string, unknown> {
  rowClassName?: string;
  leadingClassName?: string;
  titleClassName?: string;
  chevronClassName?: string;
  icon?: ReactNode;
  title: ReactNode;
  running?: boolean;
  open: boolean;
  expandable?: boolean;
  expandOnRowClick?: boolean;
  keepContentWhenOpen?: boolean;
  onToggle?: () => void;
  collapsedContent?: ReactNode;
  children?: ReactNode;
  className?: string;
}

export const DisclosureRow = memo(function DisclosureRow({
  rowClassName, leadingClassName, titleClassName, chevronClassName,
  icon, title, running, open, expandable = true, expandOnRowClick = true,
  keepContentWhenOpen = false, onToggle, collapsedContent, children,
}: DisclosureRowProps) {
  const clickable = expandable && expandOnRowClick;
  return (
    <div className={rowClassName} data-open={open ? 'true' : undefined} data-running={running ? 'true' : undefined}>
      <button
        type="button"
        className={css.disclosureHead}
        aria-expanded={open}
        disabled={!expandable}
        onClick={clickable ? onToggle : undefined}
      >
        <span className={leadingClassName ?? css.leading}>
          {icon}
          <svg className={chevronClassName ?? css.chevron} data-open={open ? 'true' : undefined} width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">
            <path d="M4 2l4 4-4 4" fill="none" stroke="currentColor" strokeWidth="1.5" />
          </svg>
        </span>
        <span className={titleClassName ?? css.title}>{title}</span>
        {!open && collapsedContent}
      </button>
      {(open || keepContentWhenOpen) && (
        <div className={css.disclosureBody} hidden={!open}>{children}</div>
      )}
    </div>
  );
});

export function IconThinkOutlineRegular({ size = 14, className }: IconProps) {
  return (
    <svg className={className} width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <path d="M8 1.5a4.5 4.5 0 0 0-2.6 8.17c.4.29.6.7.6 1.13v.7h4v-.7c0-.43.2-.84.6-1.13A4.5 4.5 0 0 0 8 1.5Z" fill="none" stroke="currentColor" strokeWidth="1.2" />
      <path d="M6.4 13.5h3.2M7 15h2" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" />
    </svg>
  );
}

export function FileTypeIcon({ path, className }: { path: string; className?: string }) {
  return (
    <svg className={className} width="16" height="16" viewBox="0 0 16 16" aria-hidden="true" data-path={path}>
      <path d="M4 1.5h5.5L13 5v9.5H4Z" fill="none" stroke="currentColor" strokeWidth="1.2" />
      <path d="M9.5 1.5V5H13" fill="none" stroke="currentColor" strokeWidth="1.2" />
    </svg>
  );
}

export function fileExtension(name: string): string {
  const dot = name.lastIndexOf('.');
  return dot <= 0 ? '' : name.slice(dot + 1);
}

export function fileSizeText(bytes: number): string {
  if (bytes < 1024) return `${String(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** h 的 .user-bubble 已经拥有气泡 chrome；这里只做透明包裹，避免双层气泡。 */

/** 图标统一吃 size 与 className：DSH 的调用点两样都传。 */
export interface IconProps {
  size?: number;
  className?: string;
  /** 有些调用点用 kind 传变体（引用图标的文件类型）；图标本身不画它。 */
  kind?: string;
}

/** 16×16 线性图标。DSH 原版图标藏在 GUI bundle 里；这里按同名 props 自绘，stroke 走 currentColor。 */
function Icon({ d, size = 16, className }: IconProps & { d: string }) {
  return (
    <svg className={className} width={size} height={size} viewBox='0 0 16 16' fill='none' aria-hidden='true'>
      <path d={d} stroke='currentColor' strokeWidth={1.2} strokeLinecap='round' strokeLinejoin='round' />
    </svg>
  );
}
export function IconCopyOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M5.5 5.5V3.2c0-.66.54-1.2 1.2-1.2h6.1c.66 0 1.2.54 1.2 1.2v6.1c0 .66-.54 1.2-1.2 1.2H10.5M3.2 5.5h6.1c.66 0 1.2.54 1.2 1.2v6.1c0 .66-.54 1.2-1.2 1.2H3.2c-.66 0-1.2-.54-1.2-1.2V6.7c0-.66.54-1.2 1.2-1.2Z' />;
}
export function IconCheckOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M3 8.5l3.2 3.2L13 4.5' />;
}
export function IconBranchOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M4.5 2.5v8M4.5 10.5a2 2 0 1 0 0 4 2 2 0 0 0 0-4ZM11.5 2.5a2 2 0 1 0 0 4 2 2 0 0 0 0-4ZM11.5 6.5c0 3-2.5 4-5 4' />;
}
export function IconApiOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M5 3H3.5v10H5M11 3h1.5v10H11M6.5 8h3M8 6.5v3' />;
}
export function IconChevronDownOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M4 6l4 4 4-4' />;
}
export function IconChevronRightOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M6 4l4 4-4 4' />;
}
export function IconChevronUpOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M4 10l4-4 4 4' />;
}
export function IconBrowseOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M2 4.2h4.2l1.3 1.6H14v7.2H2ZM2 4.2v8.8' />;
}
export function IconSearchOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M7.2 2.6a4.6 4.6 0 1 0 0 9.2 4.6 4.6 0 0 0 0-9.2ZM10.6 10.6L14 14' />;
}
export function IconEditOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M2.6 13.4l.7-3.1 7.4-7.4 2.4 2.4-7.4 7.4ZM10.7 2.9l2.4 2.4' />;
}
export function IconCodeOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M5.6 4.4L2.2 8l3.4 3.6M10.4 4.4L13.8 8l-3.4 3.6M9.2 2.6L6.8 13.4' />;
}
export function IconGlobeOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 1.8a6.2 6.2 0 1 0 0 12.4A6.2 6.2 0 0 0 8 1.8ZM1.8 8h12.4M8 1.8c1.7 1.7 2.6 3.9 2.6 6.2S9.7 12.5 8 14.2C6.3 12.5 5.4 10.3 5.4 8S6.3 3.5 8 1.8Z' />;
}
export function IconAgentPresetOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 2.2a3 3 0 0 1 3 3v.6a2 2 0 0 1 2 2v3.4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7.8a2 2 0 0 1 2-2v-.6a3 3 0 0 1 3-3ZM6.4 7.4v1.6M9.6 7.4v1.6' />;
}
export function IconPlanOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M3 3.4h10M3 8h10M3 12.6h6M1.6 3.4h.8M1.6 8h.8M1.6 12.6h.8' />;
}
export function IconQuestionOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 1.8a6.2 6.2 0 1 0 0 12.4A6.2 6.2 0 0 0 8 1.8ZM6.1 6.2a1.9 1.9 0 1 1 2.6 1.8c-.5.2-.7.6-.7 1.1v.4M8 11.6v.8' />;
}
export function IconSparkleRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 1.8l1.3 3.9 3.9 1.3-3.9 1.3L8 12.2 6.7 8.3 2.8 7l3.9-1.3ZM12.4 11.4l.5 1.4 1.4.5-1.4.5-.5 1.4-.5-1.4-1.4-.5 1.4-.5Z' />;
}
export function IconContextInjectionOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 2.2v11.6M2.2 8h11.6M4.6 4.6l6.8 6.8M11.4 4.6l-6.8 6.8' />;
}

/** Tooltip shim：用原生 title 承担提示，不引浮动定位库。side 只作数据属性保留。 */
export function Tooltip({ label, side, openOnClick, portal, delayMs, onlyWhenClipped, disabled, children }: {
  label: string;
  side?: string;
  /** DSH 原版用它让提示在点击后停留；原生 title 无此行为，只保留形状。 */
  openOnClick?: boolean;
  /** DSH 原版把提示挂到 body 上；原生 title 由浏览器决定位置，只留形状。 */
  portal?: boolean;
  /** 悬停多久才出提示；原生 title 由系统决定，只留形状。 */
  delayMs?: number;
  /** 只有文字被截断时才提示；原生 title 总是提示，只留形状。 */
  onlyWhenClipped?: boolean;
  /** 提示不可用（例如被禁用）；为 true 时不给 title。 */
  disabled?: boolean;
  children: ReactNode;
}) {
  return (
    <span
      className={css.tooltip}
      data-side={side}
      data-open-on-click={openOnClick || undefined}
      data-portal={portal || undefined}
      data-delay={delayMs === undefined ? undefined : String(delayMs)}
      data-only-when-clipped={onlyWhenClipped || undefined}
      title={disabled === true ? undefined : label}
    >
      {children}
    </span>
  );
}

/** 复制 shim：写系统剪贴板，1.5s 后复位 copied；剪贴板不可用时不假装成功。 */
export function useClipboardCopy(text: string): { copied: boolean; onCopy: () => void } {
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => () => { if (timer.current !== null) clearTimeout(timer.current); }, []);
  const onCopy = (): void => {
    if (typeof navigator === 'undefined' || !navigator.clipboard) return;
    void navigator.clipboard.writeText(text).then(() => {
      setCopied(true);
      if (timer.current !== null) clearTimeout(timer.current);
      timer.current = setTimeout(() => { setCopied(false); }, 1500);
    }).catch(() => { setCopied(false); });
  };
  return { copied, onCopy };
}

export function UserMessageBubble({ children, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={css.bubble} {...rest}>{children}</div>
  );
}

/** 回合尾/触发/统计用到的其余图标（原版在 primitives 包里，这里同名自绘）。 */
export function IconClockOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 1.8a6.2 6.2 0 1 0 0 12.4A6.2 6.2 0 0 0 8 1.8ZM8 4.6V8l2.6 1.6' />;
}
export function IconCordisPluginOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M6 2.5h4v2.1a1.4 1.4 0 1 1 0 2.8V9.5H8a1.4 1.4 0 1 0-2.8 0v2H3.1V9.5a1.4 1.4 0 1 1 0-2.8Z' />;
}
export function IconGoalOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 1.8a6.2 6.2 0 1 0 0 12.4A6.2 6.2 0 0 0 8 1.8ZM8 5a3 3 0 1 0 0 6 3 3 0 0 0 0-6ZM8 7.4v1.2' />;
}
export function IconPaperPlaneOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M14 2L2 7.2l4.6 1.6L14 2ZM14 2l-3.4 11.4-2.6-4.6L2 7.2' />;
}
export function IconQueueOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M2 4h12M2 8h12M2 12h8' />;
}
export function IconUsersOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M6 8.2a2.6 2.6 0 1 0 0-5.2 2.6 2.6 0 0 0 0 5.2ZM1.6 13.4c0-2 2-3.2 4.4-3.2s4.4 1.2 4.4 3.2M11 3.4a2.2 2.2 0 0 1 0 4.4M12.2 10.4c1.4.3 2.2 1.3 2.2 3' />;
}
export function IconPlayOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M5 3.2l7 4.8-7 4.8Z' />;
}
export function IconDatabaseOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 2.2c3 0 5.2.7 5.2 1.6S11 5.4 8 5.4 2.8 4.7 2.8 3.8 5 2.2 8 2.2ZM2.8 3.8v8.4c0 .9 2.2 1.6 5.2 1.6s5.2-.7 5.2-1.6V3.8M2.8 8c0 .9 2.2 1.6 5.2 1.6s5.2-.7 5.2-1.6' />;
}
export function IconGaugeOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M2 12a6 6 0 1 1 12 0M8 12l3.2-4.2M3.2 8h1M11.8 8h1' />;
}
export function IconWarningOutlineRegular({ size, className }: IconProps = {}) {
  return <Icon size={size} className={className} d='M8 2.4L14 13H2ZM8 6.4v3.2M8 11.2v.6' />;
}

/** 弹层外点关闭：pointerdown 捕获阶段判 root/panel，DSH 的同名原语行为一致。 */
/** 打开文件失败对话框用到的按钮：两种语气（primary / outline）。 */
export function Button({
  variant, className, disabled, onClick, children,
}: {
  variant?: 'primary' | 'outline';
  className?: string;
  disabled?: boolean;
  onClick?: () => void;
  children?: ReactNode;
}) {
  return (
    <button
      type="button"
      className={className === undefined ? css.button : `${css.button} ${className}`}
      data-variant={variant ?? 'outline'}
      disabled={disabled}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

/**
 * 模态框。
 *
 * 原件的 Modal 自带焦点陷阱与浮层度量；这里只保证三件事：真的盖住界面、
 * Escape 与背景点击能关、正文与页脚都在。少了焦点陷阱是可访问性的已知缺口，
 * 写在 docs/decisions/16-chat-ui-port.md 的「还没做」里，不假装有。
 */
export function Modal({
  open, onClose, closeLabel, title, description, footer, children,
}: {
  open: boolean;
  onClose: () => void;
  closeLabel?: string;
  title?: ReactNode;
  description?: ReactNode;
  footer?: ReactNode;
  children?: ReactNode;
}) {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onKeyDown);
    return () => { document.removeEventListener('keydown', onKeyDown); };
  }, [open, onClose]);
  if (!open) return null;
  return (
    <div className={css.modalBackdrop} onPointerDown={(event) => { if (event.target === event.currentTarget) onClose(); }}>
      <div className={css.modal} role='dialog' aria-modal='true' aria-label={typeof title === 'string' ? title : undefined}>
        {title === undefined ? null : <h2 className={css.modalTitle}>{title}</h2>}
        {description === undefined ? null : <p className={css.modalDescription}>{description}</p>}
        {children}
        <div className={css.modalFooter}>
          {footer}
          {closeLabel === undefined ? null : (
            <button type='button' className={css.button} data-variant='outline' onClick={onClose}>{closeLabel}</button>
          )}
        </div>
      </div>
    </div>
  );
}

/** 代码围栏的纯代码层：没有语言图层时的兜底。 */
export function FenceCodeBlock({
  lang, code, streaming, diff,
}: {
  lang: string;
  code: string;
  streaming?: boolean;
  labels?: unknown;
  /** true 表示这一块可以按下标画增删行；纯代码层不画。 */
  diff?: boolean;
}) {
  return (
    <pre className={css.fence} data-lang={lang} data-streaming={streaming ? 'true' : undefined} data-diff={diff ? 'true' : undefined}>
      <code>{code}</code>
    </pre>
  );
}

/** 一条围栏的元数据：语言、正文、是否还在流式。 */
export interface MarkdownDelegateFenceInfo {
  readonly lang: string;
  readonly code: string;
  readonly streaming?: boolean;
}

/** 右键菜单认得的三类目标：文件、外链、图片。 */
export type MarkdownMenuTarget =
  | { readonly kind: 'file'; readonly path: string; readonly line?: number }
  | { readonly kind: 'url'; readonly url: string }
  | {
    readonly kind: 'image';
    readonly url: string;
    readonly name?: string;
    readonly mediaType?: string;
    readonly path?: string;
  };

/**
 * markdown 委托层。
 *
 * 原件的这一层负责把正文里的文件提及、外链与带 diff 的围栏接到宿主的动作上。
 * h 的正文由自己的零依赖解析器画（MarkdownText），fence 渲染也走那一套，
 * 所以这里只把上下文原样收下、把孩子画出来——接文件提及时要改的是 Markdown 组件，
 * 不是在这一层假装接好了。
 */
export function MarkdownDelegateProvider({ children }: MarkdownDelegateProviderProps) {
  return <>{children}</>;
}

export interface MarkdownDelegateProviderProps {
  getTriggerProps?: (target: MarkdownMenuTarget) => Readonly<Record<string, unknown>>;
  openFile?: (path: string, options?: { readonly line?: number }) => void;
  openExternalLink?: (url: string) => void;
  fileImages?: Readonly<Record<string, unknown>>;
  renderCode?: (fence: MarkdownDelegateFenceInfo) => ReactNode;
  children?: ReactNode;
}

export function useDismissOnOutsidePointer(
  rootRef: MutableRefObject<HTMLElement | null>,
  open: boolean,
  setOpen: (open: boolean) => void,
  panelRef?: MutableRefObject<HTMLElement | null>,
): void {
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent): void => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (rootRef.current?.contains(target) === true) return;
      if (panelRef?.current?.contains(target) === true) return;
      setOpen(false);
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => { document.removeEventListener('pointerdown', onPointerDown, true); };
  }, [open, panelRef, rootRef, setOpen]);
}