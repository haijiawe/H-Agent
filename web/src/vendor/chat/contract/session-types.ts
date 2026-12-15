/**
 * SessionSeq 的最小替身：DSH 那边它是带品牌的数字（branded number），
 * 用来防止把「序号」和别的数字混用。h 的日志序号本来就是 number，
 * 这里保留那个概念，用身份函数实现，不做运行期校验——
 * 校验发生在日志读取那一侧，不在这里重复。
 */
export type SessionSeq = number;

export function SessionSeq(value: number): SessionSeq {
  return value;
}
