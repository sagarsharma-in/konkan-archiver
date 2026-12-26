from playwright.sync_api import sync_playwright
from pathlib import Path
import os
root=Path(__file__).resolve().parents[1] / 'src'
with sync_playwright() as pw:
 b=pw.chromium.launch(executable_path=os.environ.get('KONKAN_TEST_CHROMIUM') or None)
 page=b.new_page(viewport={'width':1000,'height':720})
 errors=[]; page.on('pageerror',lambda e:errors.append(str(e)))
 page.evaluate('''Object.defineProperty(window,"localStorage",{value:{getItem:()=>null,setItem:()=>{}}});window.calls=[]; window.__TAURI__={opener:{revealItemInDir:async()=>{}},core:{invoke:async (name,args)=>{window.calls.push({name,args});if(name==='get_startup_action')return {action:'open',path:'C:/test.zip'};if(name==='check_add_conflicts')return ['file000.txt'];if(name==='list_archive_contents')return {items:[{name:'Documents/report.txt',size:200,is_dir:false},{name:'Documents/Nested/deep.txt',size:25,is_dir:false},{name:'Images/cat.png',size:100,is_dir:false},{name:'Documents/shortcut.url',size:20,is_dir:false},...Array.from({length:350},(_,i)=>({name:`file${String(i).padStart(3,'0')}.txt`,size:10,is_dir:false}))],total_files:353,total_size:3820,requires_password:false};return null;}},dialog:{open:async()=>window.nextArchive||null,save:async()=>null},webview:{getCurrentWebview:()=>({onDragDropEvent:async()=>{}})},event:{listen:async()=>{}}};''')
 page.set_content((root/"index.html").read_text().replace('<script type="module" src="/main.js?v=7"></script>', ""))
 page.evaluate("(()=>{"+(root/"main.js").read_text()+"})()")
 page.wait_for_selector('[data-path="file000.txt"]')
 def row(name): return page.locator(f'[data-path="{name}"]')
 def count(n): assert page.locator('#explorer-status').inner_text().startswith(f'{n} item'),page.locator('#explorer-status').inner_text()
 row('file000.txt').click();row('file004.txt').click(modifiers=['Control']);count(2)
 row('file010.txt').click(modifiers=['Control']);count(3)
 row('file020.txt').click(modifiers=['Shift']);count(11)
 row('file020.txt').click(modifiers=['Control']);count(10)
 page.locator('#explorer-list').press('Control+a');count(352)
 page.locator('#btn-load-more').click();count(352);assert row('file349.txt').count()==1
 page.locator('#explorer-list').press('Escape');row('file000.txt').click();page.locator('#explorer-list').press('Shift+ArrowDown');count(2)
 page.locator('#btn-view-grid').click();count(2)
 page.locator('#btn-view-list').click();count(2)
 row('file000.txt').click(button='right');count(2);assert page.locator('#archive-context-menu').is_visible();page.keyboard.press('Escape')
 page.locator('[data-tree-path="Documents"]').click();assert row('Documents/report.txt').is_visible();page.locator('#btn-nav-back').click();assert row('file000.txt').is_visible();page.locator('#btn-nav-forward').click();assert row('Documents/report.txt').is_visible()
 row('Documents/shortcut.url').dblclick();assert page.get_by_text('Security Warning: Potentially Unsafe File').is_visible();page.get_by_role('button',name='Cancel',exact=True).click();assert not page.evaluate('calls.some(c=>c.name==="open_archive_entry")')
 row('Documents/shortcut.url').dblclick();page.get_by_role('button',name='Open Anyway',exact=True).click();page.wait_for_function('calls.some(c=>c.name==="open_archive_entry" && c.args.confirmedRisky===true)');print('PASS: risky external preview confirmation and cancel')
 page.locator('#btn-nav-back').click();row('file000.txt').click();page.locator('#explorer-filter').fill('file001');assert page.locator('#explorer-status').inner_text().startswith('1 item found in this folder and subfolders');page.locator('#explorer-filter').fill('')
 # Modifier drag should not initiate native extraction or erase selection.
 row('file000.txt').click();r=row('file001.txt').bounding_box();page.keyboard.down('Control');page.mouse.move(r['x']+40,r['y']+10);page.mouse.down();page.mouse.move(r['x']+60,r['y']+10);page.mouse.up();page.keyboard.up('Control');assert not page.evaluate('calls.some(c=>c.name==="drag_archive_items")')
 # Normal drag sends one native request with the selected virtual file metadata.
 row('file000.txt').click();row('file004.txt').click(modifiers=['Control']);r=row('file000.txt').bounding_box();page.mouse.move(r['x']+45,r['y']+10);page.mouse.down();page.mouse.move(r['x']+70,r['y']+10);page.mouse.up();page.wait_for_function('calls.some(c=>c.name==="drag_archive_items")');assert page.evaluate('calls.filter(c=>c.name==="drag_archive_items").length')==1;assert page.evaluate('calls.find(c=>c.name==="drag_archive_items").args.items.map(i=>i.path).sort().join(",")')=='file000.txt,file004.txt';assert page.locator('#drag-ready-bar').count()==0
 # Sorting must retain the path anchor rather than a stale numerical index.
 row('file000.txt').click();page.locator('[data-sort="name"]').click();page.locator('#btn-load-more').click();row('file001.txt').click(modifiers=['Shift']);count(2)
 page.locator('[data-sort="name"]').click();row('file000.txt').locator('input').check();row('file002.txt').locator('input').check();count(3)
 page.locator('#explorer-list').press('Escape');page.locator('[data-tree-path="Documents"]').click();page.locator('#btn-view-grid').click();r=row('Documents/report.txt').bounding_box();pane=page.locator('#explorer-list').bounding_box();page.mouse.move(pane['x']+pane['width']-5,pane['y']+pane['height']-5);page.mouse.down();page.mouse.move(r['x']+2,r['y']+2,steps=8);page.mouse.up();count(2)
 settings = page.locator('#btn-info-menu')
 dropdown = page.locator('#info-dropdown')

 if not dropdown.is_visible():
     settings.click()

 page.locator('[data-theme-val="dark"]').click()
 assert page.locator('html').get_attribute('data-theme') == 'dark'

 if not dropdown.is_visible():
     settings.click()

 page.locator('[data-theme-val="light"]').click()
 assert page.locator('html').get_attribute('data-theme') == 'light'
 if not dropdown.is_visible():
     settings.click()

 page.locator('#menu-privacy').click()
 assert page.get_by_text('Privacy and local processing').is_visible()
 page.get_by_role('button', name='Close', exact=True).click()
 page.locator('#tab-compress').click();assert page.locator('#panel-compress').is_visible();assert page.locator('#panel-extract').is_visible();page.keyboard.press('Escape');assert not page.locator('#panel-compress').is_visible();assert not page.locator('#panel-extract').evaluate('(e)=>e.inert')
 page.evaluate("window.nextArchive='C:/test.rar'");page.locator('#btn-pick-archive').click();page.wait_for_function('calls.some(c=>c.name==="list_archive_contents" && c.args.archivePath.endsWith(".rar"))');assert not page.locator('#explorer-edit-bar').is_visible();assert row('file000.txt').is_visible()
 page.evaluate("window.nextArchive='C:/test.wim'");page.locator('#btn-pick-archive').click();page.wait_for_function('calls.some(c=>c.name==="list_archive_contents" && c.args.archivePath.endsWith(".wim"))');assert not page.locator('#explorer-edit-bar').is_visible();assert row('file000.txt').is_visible()
 # Explorer address, search scope, containing folder, refresh and close.
 page.keyboard.press('Control+l');assert page.locator('#archive-address').is_visible();page.locator('#archive-address').fill('/Documents');page.locator('#archive-address').press('Enter');assert row('Documents/report.txt').is_visible();assert not page.locator('#archive-address').is_visible()
 page.locator('#explorer-filter').fill('deep.txt');assert row('Documents/Nested/deep.txt').is_visible();page.locator('#explorer-filter').fill('cat.png');assert not row('Images/cat.png').count();page.locator('#btn-search-scope').click();assert row('Images/cat.png').is_visible();assert page.locator('#explorer-status').inner_text().startswith('1 item found in archive');row('Images/cat.png').click(button='right');page.locator('[data-command="location"]').click();assert row('Images/cat.png').is_visible();count(1);assert page.locator('#btn-search-scope').get_attribute('aria-pressed')=='false'
 page.locator('[data-tree-path="Images"]').click(button='right');assert page.locator('#tree-context-menu').is_visible();assert page.locator('[data-tree-command="back"]').is_enabled();page.locator('[data-tree-command="refresh"]').click();page.wait_for_selector('[data-path="Images/cat.png"]');assert page.locator('#btn-nav-back').is_enabled();page.locator('#btn-toggle-tree').click();assert not page.locator('#folder-tree').is_visible();page.locator('#btn-toggle-tree').click();assert page.locator('#folder-tree').is_visible()
 before=page.evaluate('calls.filter(c=>c.name==="list_archive_contents").length');page.keyboard.press('F5');page.wait_for_function(f'calls.filter(c=>c.name==="list_archive_contents").length>{before}');assert row('Images/cat.png').is_visible()
 page.keyboard.press('Control+w');assert page.locator('#archive-tab-title').inner_text()=='Archive explorer';assert page.locator('#btn-run-extract').is_disabled();assert not row('Images/cat.png').count();assert page.locator('#archive-address').is_hidden();assert page.locator('.tree-empty').inner_text()=='No archive open';assert page.locator('.tree-empty').evaluate('(e)=>getComputedStyle(e).textAlign')=='center'
 page.evaluate("window.nextArchive='C:/test.zip'");page.keyboard.press('Control+o');page.wait_for_selector('[data-path="file000.txt"]');assert page.locator('#archive-tab-title').inner_text()=='test.zip'
 page.evaluate("window.nextArchive=['C:/file000.txt']");page.locator('#btn-arch-add-files').click();assert page.get_by_text('Replace files in archive?').is_visible();page.get_by_role('button',name='Cancel',exact=True).click();assert not page.evaluate('calls.some(c=>c.name==="add_to_archive")');page.locator('#btn-arch-add-files').click();page.get_by_role('button',name='Replace',exact=True).click();page.wait_for_function('calls.some(c=>c.name==="add_to_archive" && c.args.approvedReplacements[0]==="file000.txt")');page.wait_for_selector('[data-path="file000.txt"]')
 print('PASS: recursive search, sidebar context menu, refresh history, and archive replacement confirmation')
 # Native icon IPC uses only extensions and the folder sentinel; archive icons stay branded.
 import base64, struct, zlib
 def chunk(kind,data): return struct.pack('>I',len(data))+kind+data+struct.pack('>I',zlib.crc32(kind+data)&0xffffffff)
 png_bytes=b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',2,2,8,2,0,0,0))+chunk(b'IDAT',zlib.compress((b'\x00'+b'\xff\x00\x00'*2)*2))+chunk(b'IEND',b'')
 png='data:image/png;base64,'+base64.b64encode(png_bytes).decode()
 oversized=bytearray(png_bytes);oversized[16:24]=struct.pack('>II',10000,10000)
 large_png='data:image/png;base64,'+base64.b64encode(oversized).decode()
 page2=b.new_page(viewport={'width':1000,'height':720});page2.on('pageerror',lambda e:errors.append(str(e)))
 page2.evaluate("""({png,large})=>{Object.defineProperty(window,'localStorage',{value:{getItem:()=>null,setItem:()=>{}}});window.iconCalls=[];window.thumbCalls=[];window.__TAURI__={opener:{revealItemInDir:async()=>{}},core:{invoke:async(name,args)=>{if(name==='get_startup_action')return {action:'open',path:'C:/icons.zip'};if(name==='list_archive_contents')return {items:[{name:'Nested/a.txt',size:10,is_dir:false},{name:'document.pdf',size:10,is_dir:false},{name:'nested.zip',size:10,is_dir:false},{name:'photo.png',size:10,is_dir:false},{name:'huge.png',size:10,is_dir:false},{name:'secret.png',size:10,is_dir:false,encrypted:true}],total_files:6,total_size:60,requires_password:true};if(name==='read_native_icons'){iconCalls.push(args);return args.keys.map(()=>png)}if(name==='read_archive_thumbnail'){thumbCalls.push(args);return args.entryPath==='huge.png'?large:png}return null;}},dialog:{open:async()=>null,save:async()=>null},webview:{getCurrentWebview:()=>({onDragDropEvent:async()=>{}})},event:{listen:async()=>{}}};}""",{'png':png,'large':large_png})
 page2.set_content((root/'index.html').read_text().replace('<script type="module" src="/main.js?v=7"></script>', ''))
 page2.evaluate("(()=>{"+(root/'main.js').read_text()+"})()")
 page2.wait_for_function("document.querySelector('[data-path=\"document.pdf\"] img')?.src.startsWith('data:image/png')")
 assert page2.locator('[data-path="nested.zip"] img').get_attribute('src')=='assets/archive.svg'
 assert page2.evaluate("iconCalls.every(c=>c.keys.every(k=>/^(?:@folder|[a-z0-9]{1,24})$/.test(k)))")
 page2.locator('#btn-view-grid').click()
 page2.wait_for_selector('[data-path="photo.png"] .grid-thumb-img')
 page2.wait_for_function("thumbCalls.some(c=>c.entryPath==='huge.png')")
 assert page2.locator('[data-path="huge.png"] .grid-thumb-img').count()==0
 assert page2.locator('[data-path="secret.png"] [data-thumb-path]').count()==0
 assert page2.evaluate("thumbCalls.every(c=>c.entryPath!=='secret.png'&&!('password' in c))")
 page2.locator('#btn-thumbnails').click();assert page2.locator('.grid-thumb-img').count()==0
 assert page2.locator('#btn-thumbnails').get_attribute('aria-pressed')=='false'
 page2.locator('#btn-thumbnails').click();page2.wait_for_selector('[data-path="photo.png"] .grid-thumb-img')
 page2.close()
 print('PASS: native icon request and fallback, archive icon, ZIP thumbnail toggle, encrypted image exclusion and oversized image rejection')
 assert not errors,errors
 print('PASS: browser selection, 352-item select all, pagination, keyboard range, view switching, context menu, tree/history, filtering, modifier drag, single native drag request, sorting, checkboxes, marquee, themes, local privacy dialog; no JS errors')
 b.close()
