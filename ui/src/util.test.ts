import { describe, expect, test } from 'bun:test'
import { formatDate, toQuery } from './util'

describe('formatDate', () => {
  const date = new Date(2025, 0, 2, 12).toISOString()

  test('shows a numeric date in the admin post list', () => {
    expect(formatDate(date, 'short')).toBe('02.01.2025')
  })

  test('spells out the month in the blog', () => {
    expect(formatDate(date, 'long')).toMatch(/^2 января 2025\sг\.$/)
  })

  test('shows relative time for a recent post', () => {
    const twoHoursAgo = new Date(Date.now() - 2 * 60 * 60 * 1000)

    expect(formatDate(twoHoursAgo, 'relative')).toBe('2 часа назад')
  })
})

test('encodes the search term and starting result index', () => {
  const query = { q: 'C++ & Vue', start: 11 }

  expect(toQuery(query)).toBe('?q=C%2B%2B%20%26%20Vue&start=11')
})
