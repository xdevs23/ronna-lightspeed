export interface TextBlock {
  id: string
  type: 'text'
  content: string
}

export interface QuoteBlock {
  id: string
  type: 'quote'
  text: string
}

export type ComposerBlock = TextBlock | QuoteBlock

let counter = 0

function uid(): string {
  return `blk-${++counter}`
}

export function textBlock(content = ''): TextBlock {
  return { id: uid(), type: 'text', content }
}

export function quoteBlock(text: string): QuoteBlock {
  return { id: uid(), type: 'quote', text }
}

export function serialize(blocks: ComposerBlock[]): string {
  const parts: string[] = []
  for (const block of blocks) {
    if (block.type === 'quote') {
      parts.push(block.text.split('\n').map(line => `> ${line}`).join('\n'))
    } else if (block.content.trim()) {
      parts.push(block.content)
    }
  }
  return parts.join('\n\n')
}
