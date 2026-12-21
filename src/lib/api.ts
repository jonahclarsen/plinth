import { invoke, convertFileSrc, isTauri } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { defaultSettings, type Album, type Library, type Settings } from './types'
import { demoAlbums } from './demo'
import { BrowserHistory, type HistoryView } from './history'
import type { Found } from './lookup'
export const native = isTauri()
let dataDir = ''
let browserLibrary: Library = { albums: new URLSearchParams(location.search).has('demo') ? demoAlbums : [], settings: structuredClone(defaultSettings) }
const browserHistory=new BrowserHistory(browserLibrary)
const listeners = new Set<(library: Library)=>void>()
function changed(record=true) { if(record)browserHistory.record(browserLibrary);for(const listener of listeners) listener(structuredClone(browserLibrary)) }
export async function loadLibrary(): Promise<Library> {
 if (!native) return structuredClone(browserLibrary)
 const result = await invoke<{library: Library; dataDir:string}>('get_library'); dataDir=result.dataDir; return result.library
}
export function coverUrl(album: Album) { return native ? convertFileSrc(`${dataDir}/covers/${album.cover}`) : album.cover }
// A small square copy of a stored cover for animated previews, cached on disk by the app. Browser demo covers are already light.
export async function coverThumbnail(album: Album) {
 if(!native) return album.cover
 const bytes=await invoke<ArrayBuffer>('cover_thumbnail',{cover:album.cover})
 if(!(bytes instanceof ArrayBuffer)) throw new Error('No thumbnail')
 return URL.createObjectURL(new Blob([bytes],{type:'image/jpeg'}))
}
export async function subscribe(fn:(library: Library)=>void) { if(native) return listen<Library>('library-changed',e=>fn(e.payload)); listeners.add(fn);return ()=>{listeners.delete(fn)} }
export async function saveSettings(settings:Settings) { if(native) return invoke('save_settings',{settings}); browserLibrary.settings=structuredClone(settings);changed() }
export async function updateAlbum(album:Album) { if(native) return invoke('update_album',{album}); browserLibrary.albums=browserLibrary.albums.map(a=>a.id===album.id?album:a);changed() }
export async function removeAlbum(id:string) { if(native) return invoke('remove_album',{id}); browserLibrary.albums=browserLibrary.albums.filter(a=>a.id!==id);changed() }
export async function openAlbum(id:string) { if(native) return invoke('open_album',{id}); throw new Error('Opening Music is available in the installed Plinth app.') }
export async function chooseImages(single=false) { return invoke<string[]>('choose_images',{single}) }
export async function importPaths(paths:string[]) { return invoke<{added:number;duplicates:number;errors:string[]}>('import_images',{paths}) }
export async function importBrowserFiles(files: File[]) {
 let added=0,duplicates=0; const errors:string[]=[]
 for(const file of files) { try {
  if(!file.type.startsWith('image/')) throw new Error('Unsupported image format')
  const digest=await crypto.subtle.digest('SHA-256',await file.arrayBuffer()); const id=Array.from(new Uint8Array(digest),b=>b.toString(16).padStart(2,'0')).join('')
  if(browserLibrary.albums.some(a=>a.id===id)) {duplicates++;continue}
  const bitmap=await createImageBitmap(file);const scale=Math.min(1,1200/Math.max(bitmap.width,bitmap.height));const canvas=document.createElement('canvas');canvas.width=bitmap.width*scale;canvas.height=bitmap.height*scale;canvas.getContext('2d')!.drawImage(bitmap,0,0,canvas.width,canvas.height);bitmap.close()
  const stem=file.name.replace(/\.[^.]+$/,''); const parts=stem.split(' - ')
  browserLibrary.albums.push({id,title:parts.length>1?parts.slice(1).join(' - '):stem,artist:parts.length>1?parts[0]:'',date:'',url:'',playlist:'',cover:canvas.toDataURL('image/jpeg',.9),original:'',enabled:true});added++
 } catch(e) { errors.push(`${file.name}: ${String(e)}`) } }
 changed();return {added,duplicates,errors}
}

export function originalUrl(album:Album){return native?convertFileSrc(`${dataDir}/originals/${album.original}`):(album.original||album.cover)}
export async function revealArtwork(album:Album){if(native)return invoke('reveal_artwork',{id:album.id});throw new Error('Finder is available in the installed Plinth app.')}
export async function replaceArtwork(album:Album,input:string|File,source=''):Promise<Album>{
 if(native)return invoke('replace_artwork',{id:album.id,path:input})
 const file=input as File;const original=await new Promise<string>((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>resolve(String(reader.result));reader.onerror=reject;reader.readAsDataURL(file)})
 const bitmap=await createImageBitmap(file);const canvas=document.createElement('canvas');const scale=Math.min(1,1200/Math.max(bitmap.width,bitmap.height));canvas.width=bitmap.width*scale;canvas.height=bitmap.height*scale;canvas.getContext('2d')!.drawImage(bitmap,0,0,canvas.width,canvas.height);bitmap.close()
 const updated={...album,cover:canvas.toDataURL('image/jpeg',.9),original,source};browserLibrary.albums=browserLibrary.albums.map(a=>a.id===album.id?updated:a);changed();return updated
}
// Downloads full-resolution iTunes artwork in the webview (Apple allows cross-origin reads) and keeps it as the album's original.
export async function downloadArtwork(album:Album,source:string):Promise<Album>{
 const response=await fetch(source);if(!response.ok)throw new Error(`iTunes artwork returned ${response.status}`)
 const bytes=new Uint8Array(await response.arrayBuffer())
 if(native)return invoke('download_artwork',bytes,{headers:{'plinth-album':album.id,'plinth-source':source}})
 return replaceArtwork(album,new File([bytes],'itunes.jpg',{type:'image/jpeg'}),source)
}
// Adds an album found by name with its full-size cover, title, artist and release date. `added` is false when the cover is already in the collection.
export async function addFoundAlbum(found:Found):Promise<{album:Album;added:boolean}>{
 if(native)return invoke('add_found_album',{found})
 const existing=browserLibrary.albums.find(a=>a.source===found.full);if(existing)return {album:existing,added:false}
 const response=await fetch(found.full);if(!response.ok)throw new Error(`Artwork returned ${response.status}`)
 const digest=await crypto.subtle.digest('SHA-256',await response.clone().arrayBuffer());const id=Array.from(new Uint8Array(digest),b=>b.toString(16).padStart(2,'0')).join('')
 const album:Album={id,title:found.title,artist:found.artist,date:found.date,url:'',playlist:'',cover:'',original:'',enabled:true}
 browserLibrary.albums.push(album)
 const updated=await replaceArtwork(album,new File([await response.blob()],'artwork.jpg',{type:'image/jpeg'}),found.full)
 return {album:updated,added:true}
}
// Switches back to a local original the album used before; originals are never deleted, so it is re-imported from storage.
export async function restoreArtwork(album:Album,local:Album):Promise<Album>{
 if(native)return invoke('replace_artwork',{id:album.id,path:`${dataDir}/originals/${local.original}`})
 const updated={...album,cover:local.cover,original:local.original,source:''};browserLibrary.albums=browserLibrary.albums.map(a=>a.id===album.id?updated:a);changed();return updated
}
export async function showAlert(message:string){if(native)await invoke('show_alert',{message});else window.alert(message)}

export async function getHistory():Promise<HistoryView>{return native?invoke('get_history'):browserHistory.view()}
export async function navigateHistory(action:'undo'|'redo'|'restore',id?:number):Promise<HistoryView>{
 if(native)return invoke('navigate_history',{action,id:id??null})
 browserLibrary=browserHistory.navigate(action,id);changed(false);return browserHistory.view()
}

export async function getSpaces():Promise<{available:number[];reason?:string|null}>{return native?invoke('get_spaces'):{available:[1,2,3]}}
