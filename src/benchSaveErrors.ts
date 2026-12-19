export interface BenchSaveErrors { messages: string[]; more: boolean }
const MAX_ERRORS = 5;

export function emptyBenchSaveErrors(): BenchSaveErrors { return { messages: [], more: false }; }

export function addBenchSaveError(current: BenchSaveErrors, message: string): BenchSaveErrors {
  if (current.messages.includes(message)) return current;
  if (current.messages.length >= MAX_ERRORS) return current.more ? current : { ...current, more: true };
  return { ...current, messages: [...current.messages, message] };
}
