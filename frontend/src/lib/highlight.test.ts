import { describe, expect, it } from 'vitest'
import { detectLang, highlightCode } from './highlight'

describe('detectLang', () => {
  it('maps extensions and basenames case-insensitively', () => {
    expect(detectLang('src/Main.RS')).toBe('rust')
    expect(detectLang('docker/Dockerfile')).toBe('dockerfile')
  })

  it('treats names of Object.prototype members as plain text', () => {
    expect(detectLang('src/constructor')).toBe('text')
    expect(detectLang('notes.toString')).toBe('text')
    expect(detectLang('notes.valueof')).toBe('text')
  })
})

describe('highlightCode', () => {
  it('does not reuse output for same-length content with the same start', async () => {
    const prefix = 'x'.repeat(80)
    await highlightCode(`${prefix}one`, 'a.txt', 'light')
    expect(await highlightCode(`${prefix}two`, 'a.txt', 'light')).toContain(`${prefix}two`)
  })
})
