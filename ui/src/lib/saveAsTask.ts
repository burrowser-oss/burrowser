import type { Item, ThreadState } from './thread'

const NAME_CHARS = 40

/** A task name from the first message: its first 40 characters, cut at a word boundary, no ellipsis. */
export function taskNameFrom(text: string): string {
  const chars = Array.from(text.replace(/\s+/g, ' ').trim())
  if (chars.length <= NAME_CHARS) return chars.join('')
  // a word that ends exactly at the limit stays whole
  if (chars[NAME_CHARS] === ' ') return chars.slice(0, NAME_CHARS).join('')
  const cut = chars.slice(0, NAME_CHARS).lastIndexOf(' ')
  return chars.slice(0, cut > 0 ? cut : NAME_CHARS).join('')
}

/** Name and prompt for a task made from a conversation: every user message, in order. */
export function taskDraft(items: Item[]): { name: string; prompt: string } {
  const texts = items.flatMap((it) => (it.kind === 'user' ? [it.text] : []))
  return { name: taskNameFrom(texts[0] ?? ''), prompt: texts.join('\n\n') }
}

/** Whether the conversation ended its latest turn without a problem (so it can become a task). */
export function canSaveAsTask(t: ThreadState): boolean {
  if (t.running || t.lastDurationMs === undefined) return false
  if (!t.items.some((it) => it.kind === 'user')) return false
  const last = t.items[t.items.length - 1]
  // a failed or stopped run, or one without browser tools, ends the thread with a notice
  return !(last?.kind === 'notice' && (last.id.startsWith('done-') || last.id.startsWith('mcp-')))
}
