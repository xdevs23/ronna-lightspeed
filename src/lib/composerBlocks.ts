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
  startBlockId: number
  startPos: number
  endBlockId: number
  endPos: number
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
  startBlockId: number
  startPos: number
  endBlockId: number
  endPos: number
}

export function quoteBlock(source: QuoteSource): QuoteBlock {
  return {
    id: uid(),
    type: 'quote',
    text: source.text,
    startBlockId: source.startBlockId,
    startPos: source.startPos,
    endBlockId: source.endBlockId,
    endPos: source.endPos,
  }
}

export function toInputBlocks(blocks: ComposerBlock[]): InputBlock[] {
  return blocks
    .filter(b => b.type === 'quote' || (b.type === 'text' && b.content.trim()))
    .map((b): InputBlock => {
      if (b.type === 'quote') {
        return {
          type: 'quote',
          start_block_id: b.startBlockId,
          start_pos: b.startPos,
          end_block_id: b.endBlockId,
          end_pos: b.endPos,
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
        startBlockId: d.start_block_id,
        startPos: d.start_pos,
        endBlockId: d.end_block_id,
        endPos: d.end_pos,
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
