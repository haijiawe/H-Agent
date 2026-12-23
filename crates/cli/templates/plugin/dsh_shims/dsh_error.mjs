// Compatibility shim for @deepseek-ai/dsh-error. Imported DSH host modules
// construct and catch HarnessError values; H-Agent keeps the code/message/cause
// contract without depending on the full DSH package tree.
export class HarnessError extends Error {
  constructor(message, code, options) {
    super(message, options);
    this.code = typeof code === 'string' ? code : '';
    this.name = new.target.name;
  }
}

export function errorMessage(error) {
  try {
    if (error instanceof Error) return error.message;
    if (error && typeof error === 'object' && typeof error.message === 'string') return error.message;
    return typeof error === 'string' ? error : JSON.stringify(error);
  } catch {
    return '<unprintable thrown value>';
  }
}

export default { HarnessError, errorMessage };