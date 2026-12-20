import { test, expect } from '@playwright/test'
import { demoAlbums } from '../src/lib/demo'
import { defaultSettings } from '../src/lib/types'

function fakeTauri(page: import('@playwright/test').Page) {
 return page.addInitScript(({ albums, settings }) => {
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners: { event: string; handler: number }[] = []
  const calls: { command: string; args: any; enlarged: number }[] = []
  let next = 1
  Object.assign(window, {
   isTauri: true,
   __TAURI_INTERNALS__: {
    metadata: { currentWindow: { label: 'desktop-test' }, currentWebview: { label: 'desktop-test' } },
    transformCallback: (fn: (event: unknown) => void) => { const id = next++; callbacks.set(id, fn); return id },
    unregisterCallback: (id: number) => callbacks.delete(id),
    convertFileSrc: (path: string) => path.slice(path.indexOf('data:image/')),
    invoke: async (command: string, args: any = {}) => {
     if (command === 'get_library') return { dataDir: '/synthetic-demo', library: { albums, settings } }
     if (command === 'get_displays') return []
     if (command === 'plugin:event|listen') { listeners.push(args); return next++ }
     if (command === 'capture_desktop' || command === 'reveal_desktop') calls.push({ command, args, enlarged: document.querySelectorAll('.enlarged').length })
     // Exact unless a test says the desktop was hidden.
     if (command === 'capture_desktop') return (window as any).exact ?? true
     return null
    }
   },
   __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} },
   calls,
   emitTest: (event: string, payload: unknown) => { for (const l of listeners.filter(l => l.event === event)) callbacks.get(l.handler)?.({ event, id: l.handler, payload }) }
  })
 }, { albums: demoAlbums, settings: { ...defaultSettings, hoverSpeed: 1 } })
}

test('the resting desktop is captured once settled and lifted after it paints', async ({ page }) => {
 await fakeTauri(page)
 await page.goto('/?desktop=1')
 await expect(page.locator('.desktop-cell')).toHaveCount(demoAlbums.length)
 const emit = (event: string, payload: unknown) => page.evaluate(([event, payload]) => (window as any).emitTest(event, payload), [event, payload] as const)
 const calls = (command: string) => page.evaluate(command => (window as any).calls.filter((c: any) => c.command === command), command)
 const box = (await page.locator('.desktop-cell').first().boundingBox())!
 const pointer = { x: box.x + box.width / 2, y: box.y + box.height / 2, foregroundAllowed: true }

 // Hovering postpones the capture until the covers are back at rest.
 await emit('desktop-pointer', { ...pointer, visible: true })
 await expect(page.locator('.enlarged')).toHaveCount(1)
 await page.waitForTimeout(1800)
 const early = (await calls('capture_desktop')).length
 await emit('desktop-pointer', { ...pointer, visible: false })
 await expect.poll(async () => (await calls('capture_desktop')).length).toBe(early + 1)
 expect((await calls('capture_desktop')).every((c: any) => c.enlarged === 0)).toBe(true)

 // Unchanged artwork is not captured again.
 await emit('desktop-pointer', { ...pointer, visible: true })
 await emit('desktop-pointer', { ...pointer, visible: false })
 await page.waitForTimeout(2000)
 expect((await calls('capture_desktop')).length).toBe(early + 1)

 // A changed layout is.
 await page.setViewportSize({ width: 1000, height: 700 })
 await expect.poll(async () => (await calls('capture_desktop')).length).toBe(early + 2)

 // Hover waits for the still to lift.
 await emit('desktop-visible', 4)
 await emit('desktop-pointer', { ...pointer, visible: true })
 await expect(page.locator('.enlarged')).toHaveCount(0)
 await expect.poll(() => calls('reveal_desktop')).toMatchObject([{ args: { generation: 4 } }])
 await emit('desktop-pointer', { ...pointer, visible: true })
 await expect(page.locator('.enlarged')).toHaveCount(1)
})

test('the still lifts even when WebKit holds back animation frames', async ({ page }) => {
 await fakeTauri(page)
 await page.goto('/?desktop=1')
 await expect(page.locator('.desktop-cell')).toHaveCount(demoAlbums.length)
 await page.evaluate(() => { window.requestAnimationFrame = () => 0 })
 const box = (await page.locator('.desktop-cell').first().boundingBox())!
 const pointer = { x: box.x + box.width / 2, y: box.y + box.height / 2, foregroundAllowed: true, visible: true }
 await page.evaluate(() => (window as any).emitTest('desktop-visible', 7))
 await expect.poll(() => page.evaluate(() => (window as any).calls.filter((c: any) => c.command === 'reveal_desktop')), { timeout: 6000 }).toMatchObject([{ args: { generation: 7 } }])
 await page.evaluate(pointer => (window as any).emitTest('desktop-pointer', pointer), pointer)
 await expect(page.locator('.enlarged')).toHaveCount(1)
})

test('a still taken while hidden is retaken once the desktop is back on screen', async ({ page }) => {
 await fakeTauri(page)
 await page.addInitScript(() => { (window as any).exact = false })
 await page.goto('/?desktop=1')
 await expect(page.locator('.desktop-cell')).toHaveCount(demoAlbums.length)
 const calls = () => page.evaluate(() => (window as any).calls.filter((c: any) => c.command === 'capture_desktop').length)
 await expect.poll(calls).toBe(1)
 // No retrying while hidden.
 await page.waitForTimeout(2500)
 expect(await calls()).toBe(1)
 await page.evaluate(() => { (window as any).exact = true; (window as any).emitTest('desktop-visible', 1) })
 await expect.poll(calls, { timeout: 6000 }).toBe(2)
 // Exact now, so it stays.
 await page.waitForTimeout(2500)
 expect(await calls()).toBe(2)
})
