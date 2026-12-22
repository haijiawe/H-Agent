// h 侧的「框架插槽」实现：DSH 用 cordis service 注入的这些 Hook/渲染器，
// 在这里是模块级稳定函数 + 中文字典。身份稳定是刻意的——vendored 组件全是 memo，
// 每渲染新建一个函数会把 memo 打穿，流式时会整列重渲。
import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Markdown } from '../ui/Markdown';
import { PluginUserText } from '../../plugins/PluginUserText';
import { UserContent } from '../../vendor/chat/chat/UserContent';
import { ReasoningContent } from '../../vendor/chat/chat/ReasoningContent';
import type { ImageAttachment } from '../../vendor/chat/contract/conversation';
import type {
  FactoryCall,
  LoadImage, PresentationPolicy, RenderFactorySlot, RenderSlot, SlotCall, UseDisclosure,
  UseGroupAction, UsePresentation,
} from '../../vendor/chat/contract/slots';

import { t } from '../../i18n';
export { t };

export const useDisclosure: UseDisclosure = () => {
  const [expanded, setExpanded] = useState(false);
  return { expanded, setExpanded, toggle: () => setExpanded((v) => !v) };
};

/**
 * h 没有 DSH 的整套呈现策略：settled 的思考也允许预览首行；整回合折叠关掉
 * （档位在行投影层 rows.ts 做，组件层再折一次会双折）；过程组按「收起」呈现。
 */
export const POLICY = {
  settledReasoningPreview: true,
  foldCompletedTurns: false,
  foldedReplies: 'all',
  stepGrouping: 'collapsed',
  collapseTiming: 'next-input',
  liveProcessDetail: false,
  // 呈现档位。h 的「详细/精简」是行投影层的三档，不是 DSH 的两个 transcript
  // 视图；这里给 'full' 只是让原件里「是否缩略」的分支取不缩略的一侧。
  mode: 'full',
} as const satisfies PresentationPolicy;
export const usePresentation: UsePresentation = (selector) => selector(POLICY);

/**
 * 被藏起来的节点在点击时现身（DSH 用它绑定「点了就展开」）。我们没有搬 motion
 * 引擎，只挂一个原生 click 监听；返回 ref 对象，与 DSH 原版形状一致。
 */
export const useGroupAction: UseGroupAction = (hidden, reveal) => {
  const ref = useRef<HTMLDivElement | null>(null);
  const revealRef = useRef(reveal);
  revealRef.current = reveal;
  useEffect(() => {
    const node = ref.current;
    if (!hidden || node === null) return;
    const onClick = (): void => { revealRef.current(); };
    node.addEventListener('click', onClick);
    return () => { node.removeEventListener('click', onClick); };
  }, [hidden]);
  return ref;
};

function unwrapImage(value: unknown): ImageAttachment {
  if (typeof value === 'object' && value !== null && 'attachment' in value) {
    const nested = (value as { attachment?: unknown }).attachment;
    if (typeof nested === 'object' && nested !== null) return nested as ImageAttachment;
  }
  return value as ImageAttachment;
}

// 图片槽：附件 id 由会话级 loader 换成 object URL；没有 id 的旧引用退回空态，
// 不把「日志里有图片」画成一张永远转圈的图。
function UserImages({
  images,
  loadImage,
  align,
  compact,
}: {
  images: readonly ImageAttachment[];
  loadImage: LoadImage;
  align: 'start' | 'end';
  compact?: boolean;
}) {
  const [urls, setUrls] = useState<readonly (string | null)[]>([]);
  const [failed, setFailed] = useState<readonly boolean[]>([]);
  // 附件数组在 UserContent 每次渲染时都是新数组；按 id/name 取签名，避免同一张图
  // 因为父组件重绘而反复请求。
  const signature = images.map((image) => image.id ?? image.url ?? image.name ?? '').join('\u0000');
  useEffect(() => {
    let alive = true;
    setUrls(images.map(() => null));
    setFailed(images.map(() => false));
    const loadAll = async (): Promise<void> => {
      const next = await Promise.all(
        images.map(async (image) => {
          try {
            return await loadImage(image);
          } catch {
            return null;
          }
        }),
      );
      if (!alive) return;
      setUrls(next);
      setFailed(next.map((url) => url === null));
    };
    void loadAll();
    return () => { alive = false; };
  }, [signature, loadImage]);

  if (images.length === 0) return null;
  return (
    <div
      className={`chat-user-images${compact === true ? ' chat-user-images-compact' : ''}`}
      data-align={align}
    >
      {images.map((image, index) => {
        const url = urls[index] ?? null;
        const name = image.name ?? t("dyn.921e2beb30");
        if (url !== null) {
          return (
            <img
              key={`${image.id ?? image.name ?? 'image'}-${String(index)}`}
              className="chat-user-image"
              src={url}
              alt={name}
              loading="lazy"
              decoding="async"
            />
          );
        }
        return (
          <div
            key={`${image.id ?? image.name ?? 'image'}-${String(index)}`}
            className={`chat-user-image-placeholder${failed[index] === true ? ' is-failed' : ''}`}
            title={failed[index] === true ? t("dyn.d328616b00", { v1: name }) : name}
          >
            <span aria-hidden="true">{failed[index] === true ? '⚠' : '▧'}</span>
            <span>{failed[index] === true ? t("ui.d9f607a200") : t("ui.f950213ab7")}</span>
          </div>
        );
      })}
    </div>
  );
}

// 日志里已经有图片附件（user/message 的 attachments 会带 id），图片槽走会话级
// loader；还没有 id 的旧引用由 ChatUserMessage 折成文件卡，不会画成图片。
export const renderSlot: RenderSlot = ((key: string, ...rest: readonly unknown[]) => {
  if (key === 'conversation.chat.user.images') {
    const body = rest[0] as Extract<SlotCall, { key: 'conversation.chat.user.images' }>;
    return (
      <UserImages
        images={(body.images as unknown[]).map(unwrapImage)}
        loadImage={body.loadImage}
        align={body.align}
        {...(body.compact === true ? { compact: true } : {})}
      />
    );
  }
  if (key === 'conversation.chat.message.images') {
    const body = rest[0] as Extract<SlotCall, { key: 'conversation.chat.message.images' }>;
    return (
      <UserImages
        images={body.images.map((image) => unwrapImage(image.attachment))}
        loadImage={body.loadImage}
        align={body.align}
        {...(body.compact === true ? { compact: true } : {})}
      />
    );
  }
  if (key === 'conversation.chat.reasoning.body') {
    // 泛型 K 与 props 的判别联合在回调参数位置不相关，TS 窄不动；按键取成员。
    const body = rest[0] as Omit<Extract<SlotCall, { key: 'conversation.chat.reasoning.body' }>, 'key'>;
    return <Markdown text={body.text} />;
  }
  // 没实现的键回落到原件给的兜底。之前这里返回 null，于是 ChatView 自己画的
  // 围栏代码块（带复制按钮与 diff 图层）整块消失——空白看起来像「日志里没有」，
  // 其实是插槽吞了。回落到 fallback 至少是原件本来要画的东西。
  const options = rest[1] as { readonly fallback?: ReactNode } | undefined;
  return options?.fallback ?? null;
}) as RenderSlot;

// 用户正文交给原生插件槽位 conversation.user.text 渲染；没有贡献时保持默认纯文本。
// 用户正文与推理正文都是「一段文本」，两种槽用同一个实现；判别联合在回调参数
// 位置不相关，所以按键取成员，而不是指望 TS 收窄。
export const renderFactorySlot: RenderFactorySlot = (key, props) => {
  if (key === 'conversation.chat.user.content') {
    // 正文交给 DSH 原件 UserContent：它负责气泡里的排版、附件与引用标签。
    // 之前这里回一个 <p class="user-text">，于是气泡皮（UserMessageBubble）
    // 根本没被用上——真机截图里用户消息是右对齐的一行裸字，没有底色和圆角。
    const body = props as Omit<Extract<FactoryCall, { key: 'conversation.chat.user.content' }>, 'key'>;
    const contentProps = {
      content: body.content,
      loadImage: body.loadImage,
      facts: body.facts ?? {},
      interactive: body.interactive ?? false,
      renderSlot,
      renderFactorySlot,
      t,
    } as unknown as Parameters<typeof UserContent>[0];
    return <UserContent {...contentProps} />;
  }
  if (key === 'conversation.user.text') {
    // UserContent 把正文交给这个槽：宿主默认画纯文本，原生插件可接管整段正文。
    const text = props as unknown as { text: string; facts?: Record<string, unknown> };
    return (
      <PluginUserText
        className="user-text"
        text={text.text}
        {...(text.facts === undefined ? {} : { facts: text.facts })}
      />
    );
  }
  const body = props as Omit<Extract<FactoryCall, { key: 'conversation.chat.reasoning.content' }>, 'key'>;
  return <ReasoningContent text={body.text} running={body.running} t={t} />;
};

// 默认加载器只给单元测试与「没有会话」的静态渲染用；真正的会话由 SessionView
// 用 createSessionImageLoader 换掉。导出 setter 而不是让每个组件都去拿 store，
// 是因为 DSH 的插槽是模块级函数，没有可以传 props 的中间层。
let activeImageLoader: LoadImage = () => Promise.reject(new Error(t("dyn.8bde764350")));

export function setImageLoader(loader: LoadImage | null): void {
  activeImageLoader = loader ?? (() => Promise.reject(new Error(t("dyn.8bde764350"))));
}

export const loadImage: LoadImage = (attachment) => activeImageLoader(attachment);
