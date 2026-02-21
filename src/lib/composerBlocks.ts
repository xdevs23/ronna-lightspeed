import type { InputBlock, DraftBlock } from '@/lib/types'

export interface TextBlock {
  id: string
  type: 'text'
  content: string
}

export interface QuoteBlock {
  id: string
  type: 'quote'
  text: string
  quotedMessageId: number
  substringStart: number
  substringEnd: number
}

export type ComposerBlock = TextBlock | QuoteBlock

let counter = 0

function uid(): string {
  return `blk-${++counter}`
}

export function textBlock(content = ''): TextBlock {
  return { id: uid(), type: 'text', content }
}

export interface QuoteSource {
  text: string
  messageId: number
  substringStart: number
  substringEnd: number
}

export function quoteBlock(source: QuoteSource): QuoteBlock {
  return {
    id: uid(),
    type: 'quote',
    text: source.text,
    quotedMessageId: source.messageId,
    substringStart: source.substringStart,
    substringEnd: source.substringEnd,
  }
}

export function toInputBlocks(blocks: ComposerBlock[]): InputBlock[] {
  return blocks
    .filter(b => b.type === 'quote' || (b.type === 'text' && b.content.trim()))
    .map((b): InputBlock => {
      if (b.type === 'quote') {
        return {
          type: 'quote',
          quoted_message_id: b.quotedMessageId,
          substring_start: b.substringStart,
          substring_end: b.substringEnd,
        }
      }
      return { type: 'text', content: b.content }
    })
}

/** Reconstruct ComposerBlocks from backend DraftBlocks (loaded from DB). */
export function fromDraftBlocks(drafts: DraftBlock[]): ComposerBlock[] {
  if (drafts.length === 0) return [textBlock()]

  const blocks: ComposerBlock[] = drafts.map((d): ComposerBlock => {
    if (d.type === 'quote') {
      return quoteBlock({
        text: d.text,
        messageId: d.quoted_message_id,
        substringStart: d.substring_start,
        substringEnd: d.substring_end,
      })
    }
    return textBlock(d.content)
  })

  // Ensure trailing text block for editing
  const last = blocks[blocks.length - 1]
  if (!last || last.type !== 'text') {
    blocks.push(textBlock())
  }

  return blocks
}
