// DSH 的 chat-settings 在 asar 里没有单独文件（构建时内联），这里只声明
// 滚动控制器真正用到的那个枚举：它决定阅读位置与折叠策略怎么复位。
// h 的偏好里已有同名成员（'compact' | 'comfortable' | 'detailed' 之外的
// 阅读模式），这里保持 DSH 原件的两个值，映射在适配层做。

/** 阅读视图档位：原件在档位变化时重置折叠预留与阅读采样。 */
export type TranscriptViewMode = 'compact' | 'full';
