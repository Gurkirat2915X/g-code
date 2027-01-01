mod ops;

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ops::{
    ComponentId, InstallPlan, LocalInstall, OpProgress, RemoteCatalog, WizardAction, detect_local,
    fetch_catalog, launch_gcode, run_plan, version_is_newer,
};
use ratatui::Frame;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Terminal;

// Exact `g-code` TUI Unicode banner
const LOGO_LINES: [&str; 6] = [
    " ██████╗         ██████╗  ██████╗ ██████╗ ███████╗",
    "██╔════╝        ██╔════╝ ██╔═══██╗██╔══██╗██╔════╝",
    "██║  ███╗ █████╗██║      ██║   ██║██║  ██║█████╗  ",
    "██║   ██║ ╚════╝██║      ██║   ██║██║  ██║██╔══╝  ",
    "╚██████╔╝       ╚██████╗ ╚██████╔╝██████╔╝███████╗",
    " ╚═════╝         ╚═════╝  ╚═════╝ ╚═════╝ ╚══════╝",
];

// Exact `g-code` TUI palette
const ACCENT: Color = Color::Rgb(187, 154, 247);      // #bb9af7 cosmic violet
const ACCENT_SOFT: Color = Color::Rgb(125, 207, 255); // #7dcfff electric star cyan
const SUCCESS: Color = Color::Rgb(115, 218, 202);     // #73daca aurora teal
const WARNING: Color = Color::Rgb(224, 175, 104);     // #e0af68 warm solar gold
const ERROR: Color = Color::Rgb(247, 118, 142);       // #f7768e nebula rose
const TEXT: Color = Color::Rgb(218, 224, 250);
const TEXT_DIM: Color = Color::Rgb(162, 172, 212);
const MUTED: Color = Color::Rgb(84, 94, 140);
const CARD_BG: Color = Color::Rgb(11, 13, 26);
const BADGE_FG: Color = Color::Rgb(11, 13, 24);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Welcome,
    Components,
    UninstallConfirm,
    Progress,
    Done,
}

struct SetupApp {
    tick: usize,
    page: Page,
    cursor: usize,
    local: LocalInstall,
    local_slot: Arc<Mutex<Option<LocalInstall>>>,
    catalog_slot: Arc<Mutex<Result<Option<RemoteCatalog>, String>>>,
    catalog: Option<RemoteCatalog>,
    catalog_error: Option<String>,
    sel_gcode: bool,
    sel_ghub: bool,
    sel_browser: bool,
    add_to_path: bool,
    create_shortcut: bool,
    remove_user_data: bool,
    launch_gcode: bool,
    last_action: WizardAction,
    progress: Arc<Mutex<OpProgress>>,
    should_quit: bool,
    launch_on_exit: bool,
    hitboxes: Vec<(Rect, usize)>,
}

impl SetupApp {
    fn new() -> Self {
        let catalog_slot = Arc::new(Mutex::new(Ok(None)));
        let slot_bg = Arc::clone(&catalog_slot);
        std::thread::spawn(move || {
            let res = fetch_catalog().map(Some);
            if let Ok(mut g) = slot_bg.lock() {
                *g = res;
            }
        });
        // Local detection probes `g-code.exe --version`; run it off the UI
        // thread (a hung old binary must not stall the first render).
        let local_slot: Arc<Mutex<Option<LocalInstall>>> = Arc::new(Mutex::new(None));
        let local_bg = Arc::clone(&local_slot);
        std::thread::spawn(move || {
            let l = detect_local();
            if let Ok(mut g) = local_bg.lock() {
                *g = Some(l);
            }
        });
        Self {
            tick: 0,
            page: Page::Welcome,
            cursor: 0,
            sel_gcode: true,
            sel_ghub: true,
            sel_browser: false,
            add_to_path: true,
            create_shortcut: true,
            remove_user_data: false,
            launch_gcode: true,
            last_action: WizardAction::Install,
            local: LocalInstall::default(),
            local_slot,
            catalog_slot,
            catalog: None,
            catalog_error: None,
            progress: Arc::new(Mutex::new(OpProgress::default())),
            should_quit: false,
            launch_on_exit: false,
            hitboxes: Vec::new(),
        }
    }

    fn update_available(&self) -> bool {
        let (Some(cat), Some(loc)) = (&self.catalog, &self.local.gcode_version) else {
            return false;
        };
        version_is_newer(&cat.latest_tag, loc)
    }

    fn on_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        if let Ok(mut g) = self.local_slot.try_lock()
            && let Some(local) = g.take()
        {
            self.local = local;
            // Mirror the original startup defaults now that detection landed.
            let has_any = self.local.any_installed();
            self.sel_gcode = if has_any { self.local.gcode_installed } else { true };
            self.sel_ghub = if has_any { self.local.ghub_installed } else { true };
            self.sel_browser = self.local.browser_installed;
        }
        if self.catalog.is_none() && self.catalog_error.is_none() {
            if let Ok(g) = self.catalog_slot.try_lock() {
                match &*g {
                    Ok(Some(cat)) => self.catalog = Some(cat.clone()),
                    Err(err) => self.catalog_error = Some(err.clone()),
                    Ok(None) => {}
                }
            }
        }
        if self.page == Page::Progress {
            if let Ok(p) = self.progress.try_lock() {
                if !p.running && p.done {
                    self.page = Page::Done;
                    self.cursor = 0;
                    self.local = detect_local();
                    let not_uninst = self.last_action != WizardAction::Uninstall;
                    self.launch_gcode = self.local.gcode_installed && not_uninst;
                }
            }
        }
    }

    fn start_action(&mut self, action: WizardAction) {
        self.last_action = action;
        let (ig, ih, ib) = match action {
            WizardAction::Update | WizardAction::Repair => (
                self.local.gcode_installed,
                self.local.ghub_installed,
                self.local.browser_installed,
            ),
            WizardAction::Uninstall => (false, false, false),
            _ => (self.sel_gcode, self.sel_ghub, self.sel_browser),
        };
        if action != WizardAction::Uninstall && action != WizardAction::Modify && !ig && !ih && !ib {
            return;
        }
        let plan = InstallPlan {
            mode: action,
            install_gcode: ig,
            install_ghub: ih,
            install_browser: ib,
            add_to_path: self.add_to_path,
            create_shortcut: self.create_shortcut,
            remove_user_data: self.remove_user_data,
        };
        if let Ok(mut p) = self.progress.lock() {
            *p = OpProgress {
                running: true,
                step_label: "Starting…".into(),
                overall: 0.02,
                ..Default::default()
            };
        }
        self.page = Page::Progress;
        run_plan(plan, self.catalog.clone(), Arc::clone(&self.progress));
    }

    fn handle_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        if mods.contains(KeyModifiers::CONTROL) && matches!(code, KeyCode::Char('c') | KeyCode::Char('C')) {
            self.should_quit = true;
            return;
        }
        match self.page {
            Page::Welcome => {
                let max = if self.local.any_installed() { 3 } else { 0 };
                match code {
                    KeyCode::Esc | KeyCode::Char('q') => self.should_quit = true,
                    KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(max),
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if !self.local.any_installed() {
                            self.page = Page::Components;
                            self.cursor = 0;
                        } else {
                            match self.cursor {
                                0 => self.start_action(WizardAction::Update),
                                1 => {
                                    self.page = Page::Components;
                                    self.cursor = 0;
                                }
                                2 => self.start_action(WizardAction::Repair),
                                3 => {
                                    self.page = Page::UninstallConfirm;
                                    self.cursor = 0;
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Page::Components => match code {
                KeyCode::Esc => {
                    self.page = Page::Welcome;
                    self.cursor = 0;
                }
                KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(5),
                KeyCode::Char(' ') => match self.cursor {
                    0 => {
                        if self.local.any_installed() {
                            self.sel_gcode = !self.sel_gcode;
                        }
                    }
                    1 => self.sel_ghub = !self.sel_ghub,
                    2 => self.sel_browser = !self.sel_browser,
                    3 => self.add_to_path = !self.add_to_path,
                    4 => self.create_shortcut = !self.create_shortcut,
                    _ => {}
                },
                KeyCode::Enter => {
                    if self.cursor == 5 {
                        let action = if self.local.any_installed() {
                            WizardAction::Modify
                        } else {
                            WizardAction::Install
                        };
                        self.start_action(action);
                    } else {
                        self.handle_key(KeyCode::Char(' '), KeyModifiers::NONE);
                    }
                }
                _ => {}
            },
            Page::UninstallConfirm => match code {
                KeyCode::Esc => {
                    self.page = Page::Welcome;
                    self.cursor = 0;
                }
                KeyCode::Char('d') | KeyCode::Char(' ') => {
                    self.remove_user_data = !self.remove_user_data;
                }
                KeyCode::Enter => self.start_action(WizardAction::Uninstall),
                _ => {}
            },
            Page::Progress => {
                if let Ok(p) = self.progress.lock() {
                    if p.failed.is_some() && matches!(code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                        self.page = Page::Welcome;
                        self.cursor = 0;
                    }
                }
            }
            Page::Done => match code {
                KeyCode::Char('g') if self.local.gcode_installed => self.launch_gcode = !self.launch_gcode,
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => {
                    self.launch_on_exit = self.last_action != WizardAction::Uninstall;
                    self.should_quit = true;
                }
                _ => {}
            },
        }
    }
    fn handle_click(&mut self, col: u16, row: u16) {
        let pos = ratatui::layout::Position::new(col, row);
        let Some(&(_, id)) = self.hitboxes.iter().find(|(r, _)| r.contains(pos)) else {
            return;
        };
        match self.page {
            Page::Welcome => {
                if !self.local.any_installed() {
                    self.page = Page::Components;
                    self.cursor = 0;
                } else {
                    self.cursor = id;
                    self.handle_key(KeyCode::Enter, KeyModifiers::NONE);
                }
            }
            Page::Components => {
                self.cursor = id;
                if id == 5 {
                    self.handle_key(KeyCode::Enter, KeyModifiers::NONE);
                } else {
                    self.handle_key(KeyCode::Char(' '), KeyModifiers::NONE);
                }
            }
            Page::UninstallConfirm => match id {
                0 => self.remove_user_data = !self.remove_user_data,
                1 => self.start_action(WizardAction::Uninstall),
                2 => {
                    self.page = Page::Welcome;
                    self.cursor = 0;
                }
                _ => {}
            },
            Page::Progress => {
                if id == 0 {
                    self.page = Page::Welcome;
                    self.cursor = 0;
                }
            }
            Page::Done => match id {
                0 if self.local.gcode_installed => self.launch_gcode = !self.launch_gcode,
                2 => {
                    self.launch_on_exit = self.last_action != WizardAction::Uninstall;
                    self.should_quit = true;
                }
                _ => {}
            },
        }
    }
}

struct TermGuard;
impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
    }
}

fn main() -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let _guard = TermGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let mut app = SetupApp::new();

    let tick_rate = Duration::from_millis(55);
    let mut last_tick = Instant::now();

    loop {
        terminal.draw(|f| render(f, &mut app))?;

        let timeout = tick_rate.saturating_sub(last_tick.elapsed());
        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    app.handle_key(key.code, key.modifiers);
                }
                Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                    app.handle_click(mouse.column, mouse.row);
                }
                _ => {}
            }
        }
        if last_tick.elapsed() >= tick_rate {
            app.on_tick();
            last_tick = Instant::now();
        }
        if app.should_quit {
            break;
        }
    }

    drop(terminal);
    drop(_guard);

    if app.launch_on_exit && app.launch_gcode {
        launch_gcode();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Authentic `g-code` TUI Cosmic Renderer
// ---------------------------------------------------------------------------

fn render(frame: &mut Frame, app: &mut SetupApp) {
    app.hitboxes.clear();
    let area = frame.area();
    render_cosmos(frame, area, app.tick);

    let card_w = area.width.saturating_sub(4).clamp(44.min(area.width), 74.min(area.width));
    let card_h = match app.page {
        Page::Welcome => 19,
        Page::Components => 18,
        Page::UninstallConfirm => 12,
        Page::Progress => 15,
        Page::Done => 13,
    }
    .min(area.height.saturating_sub(2));
    let x = area.x + area.width.saturating_sub(card_w) / 2;
    let y = area.y + area.height.saturating_sub(card_h) / 2;
    let card = Rect::new(x, y, card_w, card_h);
    frame.render_widget(Clear, card);

    let tag_str = app
        .catalog
        .as_ref()
        .map(|c| c.latest_tag.as_str())
        .or_else(|| app.catalog_error.as_ref().map(|_| "offline"))
        .unwrap_or("checking…");

    let block = Block::default()
        .title(Span::styled(
            format!(" ✦ g-code setup · {tag_str} "),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(CARD_BG));

    let inner = block.inner(card);
    frame.render_widget(block, card);

    match app.page {
        Page::Welcome => render_welcome(frame, inner, app),
        Page::Components => render_components(frame, inner, app),
        Page::UninstallConfirm => render_uninstall(frame, inner, app),
        Page::Progress => render_progress(frame, inner, app),
        Page::Done => render_done(frame, inner, app),
    }
}

fn render_welcome(frame: &mut Frame, area: Rect, app: &mut SetupApp) {
    let chunks = Layout::vertical([
        Constraint::Length(6),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .split(area);

    let logo_lines: Vec<Line<'static>> = LOGO_LINES
        .iter()
        .enumerate()
        .map(|(r, line)| shimmer_logo_line(line, r, app.tick))
        .collect();
    frame.render_widget(Paragraph::new(logo_lines).alignment(Alignment::Center), chunks[0]);
    frame.render_widget(Paragraph::new(cosmic_divider(chunks[1].width, app.tick)), chunks[1]);

    if !app.local.any_installed() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "lightweight rust-based coding harness · installer",
                Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
            )))
            .alignment(Alignment::Center),
            chunks[2],
        );
        let body = vec![
            Line::default(),
            Line::from(Span::styled(
                "▸ [ Enter ]  Choose components & install",
                Style::default()
                    .fg(BADGE_FG)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            )),
        ];
        frame.render_widget(Paragraph::new(body).alignment(Alignment::Center), chunks[3]);
        if chunks[3].height >= 2 {
            app.hitboxes.push((Rect::new(chunks[3].x, chunks[3].y + 1, chunks[3].width, 1), 0));
        }
    } else {
        let sum = format!(
            "g-code: {}  ·  G-HUB: {}  ·  browser: {}",
            app.local
                .gcode_version
                .as_deref()
                .unwrap_or(if app.local.gcode_installed { "yes" } else { "no" }),
            if app.local.ghub_installed { "yes" } else { "no" },
            if app.local.browser_installed { "yes" } else { "no" },
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(sum, Style::default().fg(TEXT_DIM))))
                .alignment(Alignment::Center),
            chunks[2],
        );

        let upd_label = if app.update_available() {
            format!(
                "Update to {}",
                app.catalog.as_ref().map(|c| c.latest_tag.as_str()).unwrap_or("latest")
            )
        } else {
            "Update (up to date)".into()
        };
        let opts = [
            (upd_label, "Upgrade installed binaries from GitHub", SUCCESS),
            ("Add / remove modules".into(), "Install or delete G-HUB & g-code-browser", ACCENT_SOFT),
            ("Repair".into(), "Re-download & verify SHA-256 checksums", WARNING),
            ("Uninstall".into(), "Remove binaries, shortcuts & PATH entry", ERROR),
        ];
        let mut lines = Vec::new();
        for (idx, (title, desc, col)) in opts.iter().enumerate() {
            if (idx as u16) < chunks[3].height {
                app.hitboxes.push((
                    Rect::new(chunks[3].x, chunks[3].y + idx as u16, chunks[3].width, 1),
                    idx,
                ));
            }
            let active = idx == app.cursor;
            let bg = if active { Color::Rgb(24, 30, 54) } else { CARD_BG };
            let mark = if active { "▸ " } else { "  " };
            lines.push(Line::from(vec![
                Span::styled(mark, Style::default().fg(ACCENT).bg(bg)),
                Span::styled(
                    format!("{title:<24}"),
                    Style::default()
                        .fg(if active { *col } else { TEXT })
                        .bg(bg)
                        .add_modifier(if active { Modifier::BOLD } else { Modifier::empty() }),
                ),
                Span::styled(*desc, Style::default().fg(TEXT_DIM).bg(bg)),
            ]));
        }
        frame.render_widget(Paragraph::new(lines), chunks[3]);
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑/↓", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
            Span::styled(" Select · ", Style::default().fg(MUTED)),
            Span::styled("Enter", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
            Span::styled(" Confirm · ", Style::default().fg(MUTED)),
            Span::styled("Esc/q", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(" Quit", Style::default().fg(MUTED)),
        ])),
        chunks[4],
    );
}

fn render_components(frame: &mut Frame, area: Rect, app: &mut SetupApp) {
    let modifying = app.local.any_installed();
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(6),
        Constraint::Length(1),
    ])
    .split(area);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            if modifying {
                "Add or remove components  (config, keys & chats preserved)"
            } else {
                "Select components to install"
            },
            Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
        ))),
        chunks[0],
    );
    frame.render_widget(Paragraph::new(cosmic_divider(chunks[1].width, app.tick)), chunks[1]);

    let make_status = |id: ComponentId, checked: bool| {
        if modifying {
            match (app.local.is_installed(id), checked) {
                (true, true) => ("[installed]", SUCCESS),
                (true, false) => ("[will remove]", ERROR),
                (false, true) => ("[will install]", ACCENT_SOFT),
                (false, false) => ("[not installed]", MUTED),
            }
        } else if id == ComponentId::GCode {
            ("[required]", ACCENT)
        } else {
            ("[optional]", MUTED)
        }
    };

    let items: Vec<(bool, String, String, Color)> = vec![
        {
            let (st, c) = make_status(ComponentId::GCode, app.sel_gcode);
            (app.sel_gcode, "g-code CLI & TUI".into(), format!("~6.8 MB  {st}"), c)
        },
        {
            let (st, c) = make_status(ComponentId::GHub, app.sel_ghub);
            (app.sel_ghub, "G-HUB Desktop".into(), format!("~4.1 MB  {st}"), c)
        },
        {
            let (st, c) = make_status(ComponentId::Browser, app.sel_browser);
            (app.sel_browser, "g-code-browser (MCP)".into(), format!("~3.1 MB  {st}"), c)
        },
        (app.add_to_path, "Add g-code to user PATH".into(), "run `g-code` anywhere".into(), TEXT_DIM),
        (app.create_shortcut, "Create Desktop shortcut".into(), "OneDrive-safe".into(), TEXT_DIM),
    ];

    let mut lines = Vec::new();
    for (idx, (chk, name, meta, col)) in items.iter().enumerate() {
        if (idx as u16) < chunks[2].height {
            app.hitboxes.push((
                Rect::new(chunks[2].x, chunks[2].y + idx as u16, chunks[2].width, 1),
                idx,
            ));
        }
        let active = idx == app.cursor;
        let bg = if active { Color::Rgb(24, 30, 54) } else { CARD_BG };
        lines.push(Line::from(vec![
            Span::styled(if active { "▸ " } else { "  " }, Style::default().fg(ACCENT).bg(bg)),
            Span::styled(
                if *chk { "[x] " } else { "[ ] " },
                Style::default().fg(if *chk { ACCENT_SOFT } else { MUTED }).bg(bg).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{name:<26}"), Style::default().fg(TEXT).bg(bg)),
            Span::styled(meta.clone(), Style::default().fg(*col).bg(bg)),
        ]));
    }
    lines.push(Line::default());
    if ((items.len() + 1) as u16) < chunks[2].height {
        app.hitboxes.push((
            Rect::new(chunks[2].x, chunks[2].y + (items.len() + 1) as u16, chunks[2].width, 1),
            5,
        ));
    }
    let btn_active = app.cursor == 5;
    let btn_label = if modifying { "  Apply changes  " } else { "  Install selected  " };
    lines.push(Line::from(Span::styled(
        btn_label,
        if btn_active {
            Style::default().fg(BADGE_FG).bg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(ACCENT).bg(Color::Rgb(24, 30, 54)).add_modifier(Modifier::BOLD)
        },
    )));
    frame.render_widget(Paragraph::new(lines), chunks[2]);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑/↓", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
            Span::styled(" Move · ", Style::default().fg(MUTED)),
            Span::styled("Space", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
            Span::styled(" Toggle · ", Style::default().fg(MUTED)),
            Span::styled("Enter", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
            Span::styled(" Apply · ", Style::default().fg(MUTED)),
            Span::styled("Esc", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(" Back", Style::default().fg(MUTED)),
        ])),
        chunks[3],
    );
}

fn render_uninstall(frame: &mut Frame, area: Rect, app: &mut SetupApp) {
    if area.height >= 6 {
        app.hitboxes.push((Rect::new(area.x, area.y + 5, area.width, 1), 0));
    }
    if area.height >= 8 {
        let half = area.width / 2;
        app.hitboxes.push((Rect::new(area.x, area.y + 7, half, 1), 1));
        app.hitboxes.push((Rect::new(area.x + half, area.y + 7, area.width - half, 1), 2));
    }
    let lines = vec![
        Line::from(Span::styled("Uninstall g-code", Style::default().fg(ERROR).add_modifier(Modifier::BOLD))),
        Line::default(),
        Line::from(Span::styled(
            "Stops running processes and removes g-code, G-HUB, g-code-browser,",
            Style::default().fg(TEXT_DIM),
        )),
        Line::from(Span::styled(
            "Desktop shortcuts, and the user PATH entry.",
            Style::default().fg(TEXT_DIM),
        )),
        Line::default(),
        Line::from(vec![
            Span::styled(
                if app.remove_user_data { "[x] " } else { "[ ] " },
                Style::default().fg(if app.remove_user_data { ERROR } else { MUTED }).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Also delete config, API keys & chats (%APPDATA%\\g-code)",
                Style::default().fg(TEXT),
            ),
        ]),
        Line::default(),
        Line::from(vec![
            Span::styled("Space/d", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
            Span::styled(" Toggle data · ", Style::default().fg(MUTED)),
            Span::styled("Enter", Style::default().fg(ERROR).add_modifier(Modifier::BOLD)),
            Span::styled(" Uninstall now · ", Style::default().fg(MUTED)),
            Span::styled("Esc", Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(" Cancel", Style::default().fg(MUTED)),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_progress(frame: &mut Frame, area: Rect, app: &mut SetupApp) {
    let p = app.progress.lock().map(|g| g.clone()).unwrap_or_default();
    let orbit = ["◜", "◠", "◝", "◞", "◡", "◟"];
    let orb = orbit[(app.tick / 2) % orbit.len()];
    let pct = (p.overall * 100.0).round() as usize;
    let bar_w = (area.width as usize).saturating_sub(8).clamp(16, 52);
    let filled = ((bar_w as f32) * p.overall.clamp(0.0, 1.0)).round() as usize;

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                if p.failed.is_some() { "✗ " } else { orb },
                Style::default().fg(if p.failed.is_some() { ERROR } else { ACCENT_SOFT }),
            ),
            Span::raw("  "),
            Span::styled(p.step_label.clone(), Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
        ]),
        Line::default(),
        Line::from(vec![
            Span::styled("█".repeat(filled), Style::default().fg(if p.failed.is_some() { ERROR } else { SUCCESS })),
            Span::styled("░".repeat(bar_w.saturating_sub(filled)), Style::default().fg(MUTED)),
            Span::styled(format!("  {pct:>3}%"), Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
        ]),
        Line::default(),
    ];
    for entry in p.log.iter().rev().take(6).rev() {
        lines.push(Line::from(Span::styled(entry.clone(), Style::default().fg(TEXT_DIM))));
    }
    if p.failed.is_some() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled("Press Enter, Esc, or click here to go back.", Style::default().fg(ACCENT))));
        app.hitboxes.push((area, 0));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_done(frame: &mut Frame, area: Rect, app: &mut SetupApp) {
    let heading = match app.last_action {
        WizardAction::Uninstall => "Uninstalled cleanly",
        WizardAction::Update => "Updated successfully",
        WizardAction::Repair => "Repair complete",
        WizardAction::Modify => "Modules updated",
        WizardAction::Install => "Ready to launch",
    };
    let mut lines = vec![
        Line::from(Span::styled(format!("✦  {heading}"), Style::default().fg(SUCCESS).add_modifier(Modifier::BOLD))),
        Line::default(),
    ];
    if app.last_action != WizardAction::Uninstall && app.local.gcode_installed {
        let y = area.y + lines.len() as u16;
        app.hitboxes.push((Rect::new(area.x, y, area.width, 1), 0));
        lines.push(Line::from(vec![
            Span::styled(if app.launch_gcode { "[x] " } else { "[ ] " }, Style::default().fg(ACCENT_SOFT)),
            Span::styled("Launch g-code TUI  (g / click)", Style::default().fg(TEXT)),
        ]));
        lines.push(Line::from(Span::styled(
            "Open a new terminal to use `g-code` from PATH.",
            Style::default().fg(MUTED),
        )));
    }
    lines.push(Line::default());
    let finish_y = area.y + lines.len() as u16;
    app.hitboxes.push((Rect::new(area.x, finish_y, area.width, 1), 2));
    lines.push(Line::from(Span::styled(
        "  Enter / Click  Finish  ",
        Style::default().fg(BADGE_FG).bg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), area);
}

// ---------------------------------------------------------------------------
// Cosmic backdrop, shimmer logo, nebula divider & 1:1 diagonal comet
// ---------------------------------------------------------------------------

fn space_hash(x: u64, y: u64) -> u64 {
    let mut h = x.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ y.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 30)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

fn nebula_color(phase: f32) -> Color {
    let stops = [ACCENT, ACCENT_SOFT, SUCCESS, WARNING, ERROR, ACCENT];
    let p = phase.rem_euclid(1.0) * (stops.len() - 1) as f32;
    let i = (p.floor() as usize).min(stops.len() - 2);
    let f = p - i as f32;
    if let (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) = (stops[i], stops[i + 1]) {
        Color::Rgb(
            (r1 as f32 + (r2 as f32 - r1 as f32) * f) as u8,
            (g1 as f32 + (g2 as f32 - g1 as f32) * f) as u8,
            (b1 as f32 + (b2 as f32 - b1 as f32) * f) as u8,
        )
    } else {
        ACCENT
    }
}

fn cosmic_divider(width: u16, tick: usize) -> Line<'static> {
    let w = width as usize;
    let spans: Vec<Span<'static>> = (0..w)
        .map(|i| {
            let phase = (i as f32 / w.max(1) as f32) * 0.9 + tick as f32 * 0.03;
            Span::styled("─", Style::default().fg(nebula_color(phase)))
        })
        .collect();
    Line::from(spans)
}

fn shimmer_logo_line(row: &str, row_idx: usize, tick: usize) -> Line<'static> {
    let chars: Vec<char> = row.chars().collect();
    let len = chars.len().max(1);
    let glint = (tick * 2 + row_idx * 3) % (len + 28);
    let spans = chars
        .into_iter()
        .enumerate()
        .map(|(i, ch)| {
            if ch == ' ' {
                Span::raw(" ")
            } else if i.abs_diff(glint) <= 1 {
                Span::styled(
                    ch.to_string(),
                    Style::default().fg(Color::Rgb(245, 248, 255)).add_modifier(Modifier::BOLD),
                )
            } else {
                let phase = (i as f32 / len as f32) * 0.75 + tick as f32 * 0.045 + row_idx as f32 * 0.09;
                Span::styled(ch.to_string(), Style::default().fg(nebula_color(phase)).add_modifier(Modifier::BOLD))
            }
        })
        .collect::<Vec<_>>();
    Line::from(spans)
}

fn comet_state(tick: usize, w: usize, h: usize) -> Option<(i32, i32)> {
    let period = 68usize;
    let cycle_idx = tick / period;
    let phase = tick % period;
    if phase >= 36 || w == 0 || h == 0 {
        return None;
    }
    let hx = space_hash(cycle_idx as u64, 0xC0DE_57A7);
    let hy = space_hash(cycle_idx as u64, 0x9E37_79B9);
    let start_x = ((w as f32) * (0.42 + (hx % 58) as f32 / 100.0)).round() as i32;
    let start_y = (hy % (h / 3).max(2) as u64) as i32;
    let step = (phase as f32 * 0.85).round() as i32;
    Some((start_x - step, start_y + step))
}

fn comet_cell(col: i32, row: i32, hx: i32, hy: i32) -> Option<(char, Color)> {
    let dx = col - hx;
    let dy = hy - row;
    if dx == 0 && dy == 0 {
        return Some(('✦', Color::Rgb(255, 252, 236)));
    }
    if dx > 0 && dx <= 7 && dy == dx {
        let fade = 1.0 - (dx as f32 / 8.0);
        let ch = match dx { 1..=3 => '╱', 4..=5 => '·', _ => '.' };
        return Some((ch, Color::Rgb((145.0 * fade + 60.0) as u8, (212.0 * fade + 38.0) as u8, (255.0 * fade) as u8)));
    }
    None
}

fn render_cosmos(frame: &mut Frame, area: Rect, tick: usize) {
    let w = area.width as usize;
    let h = area.height as usize;
    let comet = comet_state(tick, w, h);
    let mut lines = Vec::with_capacity(h);

    for row in 0..h {
        let mut spans = Vec::with_capacity(w / 2 + 4);
        for col in 0..w {
            let nx = col as f32 / w.max(1) as f32;
            let ny = row as f32 / h.max(1) as f32;
            let wave = ((nx * 3.2 + tick as f32 * 0.025).sin() * (ny * 2.8 - tick as f32 * 0.018).cos()) * 0.5 + 0.5;
            let bg = Color::Rgb(
                (7.0 + wave * 14.0) as u8,
                (9.0 + wave * 11.0) as u8,
                (20.0 + wave * 28.0) as u8,
            );
            if let Some((cx, cy)) = comet
                && let Some((ch, fg)) = comet_cell(col as i32, row as i32, cx, cy)
            {
                spans.push(Span::styled(ch.to_string(), Style::default().fg(fg).bg(bg)));
                continue;
            }
            let hx = (col + tick / 5) as u64;
            let hy = row as u64;
            if space_hash(hx, hy.wrapping_add(709)) % 220 == 0 {
                let ch = if (tick / 5 + col + row) % 2 == 0 { '✦' } else { '✧' };
                spans.push(Span::styled(ch.to_string(), Style::default().fg(ACCENT_SOFT).bg(bg)));
            } else if space_hash(hx, hy.wrapping_add(313)) % 95 == 0 {
                spans.push(Span::styled("·", Style::default().fg(TEXT_DIM).bg(bg)));
            } else {
                spans.push(Span::styled(" ", Style::default().bg(bg)));
            }
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), area);
}
