// Finds album artwork and release dates by name. The app searches Apple Music and Deezer natively (Deezer sends no CORS headers);
// the browser preview queries Apple's free iTunes Search API directly (no key; roughly 20 requests a minute per client).
import { invoke } from '@tauri-apps/api/core'
import { native } from './api'
export interface Found { title: string; artist: string; date: string; thumbnail: string; full: string; service: string }
export type ArtworkMatch = Found
interface Result { collectionName?: string; artistName?: string; releaseDate?: string; artworkUrl100?: string }
const cache = new Map<string, Promise<ArtworkMatch[]>>()
// Lowercase without accents or punctuation; dropping bracketed edition notes lets "In Rainbows (Deluxe)" match "in rainbows".
export function normalize(text: string, notes = false) { const plain = text.normalize('NFKD').replace(/[\u0300-\u036f]/g, '').toLowerCase(); return (notes ? plain : plain.replace(/\s*[([][^)\]]*[)\]]/g, '')).replace(/&/g, ' and ').replace(/[^\p{L}\p{N}]+/gu, ' ').trim() }
// An exact name beats one that differs only by an edition note, which beats one containing the other's whole words.
function closeness(wanted: string, found: string) { const a = normalize(wanted), b = normalize(found); return !a || !b ? 0 : normalize(wanted, true) === normalize(found, true) ? 3 : a === b ? 2 : ` ${b} `.includes(` ${a} `) || ` ${a} `.includes(` ${b} `) ? 1 : 0 }
// Apple's image server renders any requested size up to the source, so a huge request returns the full-resolution JPEG.
export function artworkSize(url: string, size: number) { return url.replace(/\/[^/]+$/, `/${size}x${size}bb.jpg`) }
export function storefront() { try { const region = new Intl.Locale(navigator.language).maximize().region; return region && /^[A-Z]{2}$/.test(region) ? region : 'US' } catch { return 'US' } }
function fromApple(r: Result): Found[] {
 if (!r.artworkUrl100 || !r.collectionName || !r.artistName) return []
 return [{ title: r.collectionName.replace(/ - (Single|EP)$/, ''), artist: r.artistName, date: r.releaseDate?.slice(0, 10) ?? '', thumbnail: artworkSize(r.artworkUrl100, 300), full: artworkSize(r.artworkUrl100, 10000), service: 'Apple Music' }]
}
export function rank(results: Result[], artist: string, title: string, limit = 3): ArtworkMatch[] { return rankFound(results.flatMap(fromApple), artist, title, limit) }
function rankFound(results: Found[], artist: string, title: string, limit = 3): ArtworkMatch[] {
 const seen = new Set<string>()
 return results.flatMap((r, index) => {
  const titleScore = closeness(title, r.title), artistScore = closeness(artist, r.artist)
  if (!titleScore || !artistScore) return []
  return [{ score: titleScore * 2 + artistScore, index, match: r }]
 }).sort((a, b) => b.score - a.score || a.index - b.index).flatMap(({ match }) => {
  // Clean and explicit releases share a name but not an image URL; keep only the first of each.
  const name = `${normalize(match.title, true)}\n${normalize(match.artist, true)}`
  if (seen.has(match.full) || seen.has(name)) return []
  seen.add(match.full); seen.add(name); return [match]
 }).slice(0, limit)
}
// Mirrors the app's ranking: two points per query word in the title or artist, one more when every title word was typed.
function rankQuery(results: Found[], query: string, limit = 12) {
 const wanted = normalize(query, true).split(' '), seen = new Set<string>()
 return results.map((found, index) => {
  const title = normalize(found.title, true).split(' ').filter(Boolean), have = new Set([...title, ...normalize(found.artist, true).split(' ')])
  return { found, index, score: wanted.filter(w => have.has(w)).length * 2 + (title.length && title.every(w => wanted.includes(w)) ? 1 : 0) }
 }).filter(r => r.score > 0).sort((a, b) => b.score - a.score || a.index - b.index).flatMap(({ found }) => {
  const name = `${normalize(found.title, true)}\n${normalize(found.artist, true)}`
  if (seen.has(found.full) || seen.has(name)) return []
  seen.add(found.full); seen.add(name); return [found]
 }).slice(0, limit)
}
// Free-text search for adding an album, best match first.
export function searchAlbums(query: string): Promise<Found[]> {
 const key = `search:${normalize(query, true)}`
 let pending = cache.get(key)
 if (!pending) {
  pending = native ? invoke<Found[]>('search_albums', { query, country: storefront() }) : searchApple(query).then(results => rankQuery(results.flatMap(fromApple), query))
  pending.catch(() => cache.delete(key))
  cache.set(key, pending)
 }
 return pending
}
async function searchApple(term: string): Promise<Result[]> {
 const params = new URLSearchParams({ term, media: 'music', entity: 'album', limit: '25', country: storefront() })
 const response = await fetch(`https://itunes.apple.com/search?${params}`)
 if (!response.ok) throw new Error(`iTunes search returned ${response.status}`)
 return (await response.json()).results ?? []
}
// Covers for an album being edited: only results whose title and artist both match.
export function searchArtwork(artist: string, title: string): Promise<ArtworkMatch[]> {
 const key = `${normalize(artist)}\n${normalize(title)}`
 let pending = cache.get(key)
 if (!pending) {
  pending = native ? invoke<Found[]>('search_albums', { query: `${artist} ${title}`, country: storefront() }).then(found => rankFound(found, artist, title)) : searchApple(`${artist} ${title}`).then(results => rank(results, artist, title))
  // Forget failures so a later edit can try again.
  pending.catch(() => cache.delete(key))
  cache.set(key, pending)
 }
 return pending
}
