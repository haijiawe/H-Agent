// DSH 的 chat locale 有 92KB 的键表；h 的 t 接受任意键，
// 所以这里只声明类型与命名空间，不搬键表。

/** 一个翻译键（运行期是普通字符串）。 */
export type ChatKey = string;

/** DSH 的插件命名空间前缀。 */
export const NS = 'chat';
