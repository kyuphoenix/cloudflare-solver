export const ERROR_CODES = {
  AUTH: 'ERROR_KEY_DOES_NOT_EXIST',
  PAGEURL: 'ERROR_WRONG_PAGEURL',
  CAPTCHA_ID: 'ERROR_WRONG_CAPTCHA_ID',
  UNSOLVABLE: 'ERROR_CAPTCHA_UNSOLVABLE',
  NO_SLOT: 'ERROR_NO_SLOT_AVAILABLE',
  PROXY_UNREACHABLE: 'ERROR_PROXY_UNREACHABLE',
};

export class SolveError extends Error {
  /**
   * @param {'queue_timeout'|'proxy_unreachable'|'internal'} kind
   * @param {string} message
   */
  constructor(kind, message) {
    super(message);
    this.name = 'SolveError';
    this.kind = kind;
  }

  toResultError() {
    if (this.kind === 'queue_timeout') {
      return { code: ERROR_CODES.NO_SLOT, message: this.message || 'no free slot before queue timeout' };
    }
    if (this.kind === 'proxy_unreachable') {
      return { code: ERROR_CODES.PROXY_UNREACHABLE, message: this.message };
    }
    return { code: ERROR_CODES.UNSOLVABLE, message: this.message };
  }
}

export function errorBody(errorCode, errorDescription) {
  return { errorId: 1, errorCode, errorDescription };
}
