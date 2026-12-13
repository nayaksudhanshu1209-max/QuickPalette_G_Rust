# QuickPalette (`x86_64-pc-windows-msvc`) — Implementation Progress (`app.md`)

## Phase 1 — Core Shell & Windowing
- [x] `Cargo.toml` (Rust 2024 edition, `windows = "0.101"` + `windows-core = "0.101"`, `toml = "1.2"`, `parking_lot = "0.13"`, `image = "0.25"`, `serde`, `serde_json`, `base64`, `winresource`)
- [x] `build.rs` (procedural multi-size `16/32/48/256px` `resources/app.ico`, embedded icon ID `1`, `PerMonitorV2` + Common Controls v6 + `longPathAware` manifest)
- [x] `src/config/types.rs` (`AiModelProfile`, UI/theme/caret/dock enums, `SuggestionLimits`, `BangEntry`, `DockItem`, `HotkeySpec`)
- [x] `src/config/themes.rs` (8 built-in theme presets, luminance contrast, `ResolvedTheme` with solid popover colors)
- [x] `src/config/dpapi.rs` (portable `GetModuleFileNameW` directory resolver, atomic `MoveFileExW` file writes, Win32 DPAPI encrypt/decrypt with zero-on-drop `LocalFree` guard)
- [x] `src/config/mod.rs` (`AppConfig`, TOML load/save, defaults, time-decayed frecency capped at 400, URL habits capped at 200)
- [x] `src/win_utils/mod.rs` (per-monitor work area & DPI, `ComGuard`/`OleGuard`, `ShellExecuteW` launch/elevate/open-with/reveal/properties, Recycle Bin delete, safe filename rename, startup registry)
- [x] `src/win_utils/clipboard_io.rs` (retry-safe clipboard text & lossless PNG/DIB/bitmap capture, dual-format text/DIB+PNG write, no-focus `Ctrl+V` `SendInput`)
- [x] `src/win_utils/shell_ops.rs` (native `IContextMenu`, OLE `SHDoDragDrop`, `GetGUIThreadInfo` + COM `IUIAutomation` editable caret check, native file/folder pickers)
- [x] `src/hooks.rs` (solo Windows-key `WH_KEYBOARD_LL` with `0xE8` Start Menu suppression + no-focus `cb` keyboard including `Ctrl+P` + temporary on-demand `WH_MOUSE_LL` wheel/outside-click hook)
- [x] `src/main.rs` (single-instance mutex + `--silent` / second-instance wake, tray icon with `TaskbarCreated` recovery, `RegisterHotKey`, `AddClipboardFormatListener`, strict shutdown teardown order)
- [x] `src/ui/palette/input.rs` (4,096-char multi-line editor, word jump/delete, `Tab` ghost completion, `<trigger> + Space` chips, ordered `Backspace`/`Esc` peeling, `FocusChar` caret)
- [x] `src/ui/palette/layout.rs` (Top & Bottom search box anchoring, flipped row order in Bottom mode, Quick-Dock layout, hit-testing, zero-idle-CPU `PaletteAnimator`)
- [x] `src/ui/palette/render.rs` (Direct2D + DirectWrite premultiplied 32bpp DIB renderer presented via `UpdateLayeredWindow`)
- [x] `src/ui/palette/render_panels.rs` (Quote/image bars, 5 caret styles including `FocusChar`, Quick-Dock styles, 5 row selection styles, scrollbar, 100% solid opaque popovers)
- [x] `src/ui/palette/events.rs` (keyboard, shortcuts `Ctrl+,`/`Ctrl+M`/`Ctrl+N`/`Ctrl+O`/`Ctrl+P`/`Alt+1..9`, no-focus `cb` forwarding, mouse drag-select, wheel)
- [x] `src/ui/palette/mod.rs` (topmost layered `PaletteWindow`, `WS_EX_NOACTIVATE` toggle, 60s `?` auto-resume, zero-idle timers, `palette_wnd_proc`)
- [x] `src/ui/palette/actions.rs` (row refresh, opaque Model Switcher & Context Menu popovers, Quick-Dock execution, AI draft stashing)
- [x] `src/ui/mod.rs` & `app.md` (Phase 1 bootstrap settings dialog & progress tracker)

## Phase 2 — Single-Owner Plugins & Ranking
- [ ] `src/plugins/mod.rs` (fuzzy + synonym + frecency + 2-pass root quota ranker + zero-match Google / Ask AI fallbacks + 60s recent clip prompt)
- [ ] `src/plugins/calculator.rs` (recursive-descent math evaluator, depth cap 64)
- [ ] `src/plugins/apps.rs` (background `FOLDERID_AppsFolder` COM indexer for Win32 & UWP)
- [ ] `src/plugins/files.rs` (direct path handler + background `FindFirstFileExW` scanner, depth 6, max 15,000)
- [ ] `src/plugins/settings_search.rs` (~110 `ms-settings:` URIs + ~28 core `.msc`/`.cpl` admin tools, zero duplicate owners)
- [ ] `src/plugins/commands.rs` (native `PowrProf` power plans without duplicating schemes + exact 21 inline quick actions + user custom commands)
- [ ] `src/plugins/bangs.rs` (custom bangs, direct URL opener, URL habit learner)

## Phase 3 — Clipboard & Icon Engine
- [ ] `src/plugins/clipboard.rs` (retry-safe text & PNG clipboard history, `clipboard.bin` + `clipboard_images/`, `Ctrl+P` pinning, no-focus `Ctrl+V` paste)
- [ ] `src/icons/mod.rs` (28 generic + 20 brand Direct2D vector icons, file-extension mapper)
- [ ] `src/icons/auto_cache.rs` (background COM icon extractor, 5 Sobel line-art presets, 64-entry RAM LRU, 1 KB `.mask` cache, custom icon import)

## Phase 4 — Brave-Style BYOM AI & Markdown/LaTeX Renderer
- [ ] `src/ai/types.rs`, `src/ai/transport.rs`, `src/ai/engine.rs`, `src/ai/mod.rs` (WinHTTP HTTPS/localhost, UTF-8-safe SSE streaming, omit `temperature`, cross-provider failover & cooldowns, `Test Connection`, 24h cleanup)
- [ ] `src/plugins/quick_answer.rs` (`?` AI chip, Recent Chats, 60s resume, per-chat drafts, `Ctrl+N`, `WM_AI_EVENT` 60 FPS batching)
- [ ] `src/markdown/parser.rs` & `src/markdown/renderer.rs` (Markdown, GFM tables/callouts/tasks, LaTeX & `\ce{}` chemistry, `Copy | Reply` selection)

## Phase 5 — Settings GUI & CI Release Build
- [ ] `src/ui/settings_window.rs` (5 tabs + Brave-style Add/Edit Model modal with `Test Connection` + live preview)
- [ ] `.github/workflows/build.yml` (procedural multi-size `app.ico` + Release x64 EXE artifact)
