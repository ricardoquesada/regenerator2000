//! Right-pane live VICE debugger view (registers, live disassembly, memory dump, and I/O).

use crate::state::{Addr, AnnotationManager, AppState, BlockType, DocumentSettings, Label, XRef};
use crate::ui::widget::{Widget, WidgetResult};
use crate::ui_state::{ActivePane, AppAction, DebuggerDisasmCache, UIState};
use crate::vice::CiaState;
use crate::vice::state::BreakpointKind;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use regenerator2000_core::state::types::System;
use std::collections::{BTreeMap, BTreeSet};

/// Interactive widget displaying live VICE CPU state, breakpoints, watchpoints, and memory.
pub struct DebuggerView;

impl Widget for DebuggerView {
    fn render(&self, f: &mut Frame, area: Rect, app_state: &AppState, ui_state: &mut UIState) {
        const LIVE_PANEL_HEIGHT: u16 = 12; // rows reserved for live panel

        let is_active = ui_state.active_pane == ActivePane::Debugger;
        let theme = &ui_state.theme;

        let border_style = if is_active {
            Style::default().fg(theme.border_active)
        } else {
            Style::default().fg(theme.border_inactive)
        };

        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Debugger ")
            .border_style(border_style)
            .style(Style::default().bg(theme.background).fg(theme.foreground));

        let inner = block.inner(area);
        f.render_widget(block, area);

        let vs = &app_state.vice_state;

        // Connection status line
        let (status_text, status_style) = if vs.connected {
            if vs.running {
                (
                    "▶ RUNNING".to_string(),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                // Build status text with optional stop reason and ambiguous PC overlay diagnostic
                let mut text = match &vs.stop_reason {
                    Some(reason) => format!("⏸ PAUSED ← {reason}"),
                    None => "⏸ PAUSED".to_string(),
                };
                if let Some(ref amb) = vs.ambiguous_pc_status {
                    text.push_str(" | ");
                    text.push_str(amb);
                }
                let style = if ui_state.debugger_flash_remaining > 0 {
                    // Attention-grabbing flash: red background (countdown is driven by AppEvent::Tick).
                    Style::default()
                        .fg(Color::White)
                        .bg(Color::Red)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                };
                (text, style)
            }
        } else {
            (
                "○ Offline".to_string(),
                Style::default().fg(Color::DarkGray),
            )
        };

        // ---- Live Disassembly Panel (if connected and we have memory) ----
        let (status_area, live_area, debugger_area) = if vs.live_memory.is_some() && vs.connected {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1), // Status line
                    Constraint::Length(LIVE_PANEL_HEIGHT),
                    Constraint::Min(1),
                ])
                .split(inner);
            (Some(chunks[0]), Some(chunks[1]), chunks[2])
        } else {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)]) // text + empty line space
                .split(inner);
            (Some(chunks[0]), None, chunks[1])
        };

        if let Some(s_area) = status_area {
            let status_para = Paragraph::new(Line::from(Span::styled(status_text, status_style)));
            f.render_widget(status_para, s_area);
        }

        // Render live disassembly panel if we have live memory
        if let (Some(live_rect), Some(live_bytes)) = (live_area, &vs.live_memory) {
            let (disasm_rect, dump_rect) = if live_rect.width > 50 {
                let ch = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                    .split(live_rect);
                (ch[0], Some(ch[1]))
            } else {
                (live_rect, None)
            };

            let mem_start = vs.live_memory_start;
            let pc = vs.pc.unwrap_or(mem_start);

            let cache_hit = ui_state
                .debugger_disasm_cache
                .as_ref()
                .is_some_and(|cache| {
                    cache.mem_start == mem_start
                        && cache.live_bytes.as_slice() == live_bytes.as_slice()
                });
            if !cache_hit {
                let block_types: Vec<BlockType> = vec![BlockType::Code; live_bytes.len()];
                let empty_labels: BTreeMap<Addr, Vec<Label>> = BTreeMap::new();
                let empty_annotations = AnnotationManager::default();
                let empty_xrefs: BTreeMap<Addr, Vec<XRef>> = BTreeMap::new();
                let empty_splitters: BTreeSet<Addr> = BTreeSet::new();
                let settings = DocumentSettings::default();
                let collapsed: Vec<(usize, usize)> = Vec::new();

                let lines = app_state.disassembler.disassemble(
                    live_bytes,
                    &block_types,
                    &empty_labels,
                    Addr(mem_start),
                    &settings,
                    &empty_annotations,
                    &empty_xrefs,
                    &collapsed,
                    &empty_splitters,
                );
                ui_state.debugger_disasm_cache = Some(DebuggerDisasmCache {
                    mem_start,
                    live_bytes: live_bytes.clone(),
                    lines,
                });
            }
            let live_lines = ui_state
                .debugger_disasm_cache
                .as_ref()
                .map_or(&[][..], |cache| cache.lines.as_slice());

            let pc_live_idx = live_lines.iter().position(|l| l.address == pc).unwrap_or(0);
            let panel_rows = (LIVE_PANEL_HEIGHT as usize).saturating_sub(1);
            // Since status line takes 1 row above, and we have a header,
            // we need exactly 3 rows before the PC to render it at inner.y + 5.
            let rows_before_pc = 3;
            let start_idx = pc_live_idx.saturating_sub(rows_before_pc);
            let end_idx = (start_idx + panel_rows).min(live_lines.len());

            let live_style = Style::default().bg(theme.background).fg(theme.foreground);
            let pc_style = Style::default()
                .bg(theme.border_active)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD);
            let dim_style = Style::default().fg(theme.comment);
            let header_style = Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD);

            let mut live_rendered: Vec<Line> = Vec::new();
            live_rendered.push(Line::from(Span::styled(
                format!(" Live @ ${pc:04X} ─────────────────"),
                header_style,
            )));

            for line in &live_lines[start_idx..end_idx] {
                let is_pc_line = line.address == pc;
                let gutter = if is_pc_line { ">" } else { " " };
                let row_text = format!(
                    "{} ${:04X}  {:<10} {} {}",
                    gutter,
                    line.address,
                    if line.show_bytes {
                        line.bytes
                            .iter()
                            .map(|b| format!("{b:02X}"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    } else {
                        String::new()
                    },
                    line.mnemonic,
                    line.operand,
                );
                let style = if is_pc_line { pc_style } else { live_style };
                live_rendered.push(Line::from(Span::styled(row_text, style)));
            }

            while live_rendered.len() < LIVE_PANEL_HEIGHT as usize {
                live_rendered.push(Line::from(Span::styled("", dim_style)));
            }

            let live_para =
                Paragraph::new(live_rendered).style(Style::default().bg(theme.background));
            f.render_widget(live_para, disasm_rect);

            // Render memory dump if we have space
            if let Some(d_rect) = dump_rect {
                let mut dump_rendered: Vec<Line> = Vec::new();
                if let Some(dump_addr) = vs.dump_address {
                    dump_rendered.push(Line::from(Span::styled(
                        format!("Dump @ ${dump_addr:04X} ──────────────"),
                        header_style,
                    )));

                    if let Some(dump_bytes) = &vs.dump_memory {
                        let prev_dump = vs
                            .previous
                            .as_deref()
                            .and_then(|p| p.dump_memory.as_deref());
                        for i in 0..8 {
                            let start_idx = i * 8;
                            let end_idx = (start_idx + 8).min(dump_bytes.len());

                            if start_idx < dump_bytes.len() {
                                let row_addr = dump_addr.wrapping_add((i * 8) as u16);
                                let mut spans =
                                    vec![Span::styled(format!("  ${row_addr:04X}  "), dim_style)];
                                for (j, &b) in dump_bytes[start_idx..end_idx].iter().enumerate() {
                                    let global_idx = start_idx + j;
                                    let prev_b =
                                        prev_dump.and_then(|pd| pd.get(global_idx).copied());
                                    // Default to foreground (grey) or highlight if changed
                                    let style = if vs.previous.is_some() && Some(b) != prev_b {
                                        Style::default()
                                            .fg(theme.highlight_fg)
                                            .add_modifier(Modifier::BOLD)
                                    } else {
                                        Style::default().fg(theme.foreground)
                                    };
                                    spans.push(Span::styled(format!("{b:02X} "), style));
                                }
                                dump_rendered.push(Line::from(spans));
                            }
                        }
                    } else {
                        dump_rendered
                            .push(Line::from(Span::styled("  (waiting for data)", dim_style)));
                    }
                } else {
                    dump_rendered.push(Line::from(Span::styled(
                        "Dump ───────────────────",
                        header_style,
                    )));
                    dump_rendered.push(Line::from(Span::styled(
                        "  (press 'm' to config)",
                        dim_style,
                    )));
                }

                while dump_rendered.len() < LIVE_PANEL_HEIGHT as usize {
                    dump_rendered.push(Line::from(Span::styled("", dim_style)));
                }

                let dump_para =
                    Paragraph::new(dump_rendered).style(Style::default().bg(theme.background));
                f.render_widget(dump_para, d_rect);
            }
        }

        let fmt_byte = |v: Option<u8>| -> String {
            match v {
                Some(b) => format!("${b:02X}"),
                None => "?".to_string(),
            }
        };
        let fmt_word = |v: Option<u16>| -> String {
            match v {
                Some(w) => format!("${w:04X}"),
                None => "?".to_string(),
            }
        };

        // P register bits: N V - B D I Z C (bit 7 → bit 0)
        let p_flags_str = match vs.p {
            Some(p) => {
                let bits = ['N', 'V', '-', 'B', 'D', 'I', 'Z', 'C'];
                bits.iter()
                    .enumerate()
                    .map(|(i, &c)| if (p >> (7 - i)) & 1 == 1 { c } else { '.' })
                    .collect::<String>()
            }
            None => "????????".to_string(),
        };
        let p_bits_str = match vs.p {
            Some(p) => format!("{p:08b}"),
            None => "????????".to_string(),
        };

        let label_style = Style::default().fg(theme.foreground);
        let default_val_style = Style::default().fg(theme.foreground);
        let changed_val_style = Style::default()
            .fg(theme.highlight_fg)
            .add_modifier(Modifier::BOLD);
        let dim_style = Style::default().fg(theme.comment);
        let heading_style = Style::default()
            .fg(theme.label)
            .add_modifier(Modifier::BOLD);

        let has_prev = vs.previous.is_some();
        macro_rules! val_style {
            ($cur:expr, $prev:expr) => {
                if has_prev && $cur != $prev {
                    changed_val_style
                } else {
                    default_val_style
                }
            };
        }

        let prev = vs.previous.as_deref();

        let mut lines: Vec<Line> = vec![
            Line::from(Span::styled("CPU Registers", heading_style)),
            Line::from(vec![
                Span::styled("  PC  ", label_style),
                Span::styled(fmt_word(vs.pc), val_style!(vs.pc, prev.and_then(|p| p.pc))),
            ]),
            Line::from(vec![
                Span::styled("  A   ", label_style),
                Span::styled(
                    format!("{:<6}", fmt_byte(vs.a)),
                    val_style!(vs.a, prev.and_then(|p| p.a)),
                ),
                Span::styled("X   ", label_style),
                Span::styled(fmt_byte(vs.x), val_style!(vs.x, prev.and_then(|p| p.x))),
            ]),
            Line::from(vec![
                Span::styled("  Y   ", label_style),
                Span::styled(
                    format!("{:<6}", fmt_byte(vs.y)),
                    val_style!(vs.y, prev.and_then(|p| p.y)),
                ),
                Span::styled("SP  ", label_style),
                Span::styled(fmt_byte(vs.sp), val_style!(vs.sp, prev.and_then(|p| p.sp))),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::styled("  P   ", label_style),
                Span::styled("NV-BDIZC", dim_style),
            ]),
            Line::from(vec![
                Span::styled("      ", label_style),
                Span::styled(p_flags_str, val_style!(vs.p, prev.and_then(|p| p.p))),
            ]),
            Line::from(vec![
                Span::styled("      ", label_style),
                Span::styled(p_bits_str, dim_style),
            ]),
            Line::from(""),
            Line::from(Span::styled("Breakpoints", heading_style)),
        ];

        let exec_bps: Vec<_> = vs
            .breakpoints
            .iter()
            .filter(|bp| bp.kind == BreakpointKind::Exec)
            .collect();
        let watchpoints: Vec<_> = vs
            .breakpoints
            .iter()
            .filter(|bp| bp.kind != BreakpointKind::Exec)
            .collect();

        if exec_bps.is_empty() {
            lines.push(Line::from(Span::styled("  (none)", dim_style)));
        } else {
            for bp in &exec_bps {
                let bp_style = if bp.enabled {
                    Style::default()
                        .fg(ui_state.theme.error_fg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    dim_style
                };
                let flag = if bp.enabled { "●" } else { "○" };
                lines.push(Line::from(vec![
                    Span::styled(format!("  {flag} "), bp_style),
                    Span::styled(format!("#{:<3}", bp.id), dim_style),
                    Span::styled(format!("${:04X}", bp.address), default_val_style),
                ]));
            }
        }

        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("Watchpoints", heading_style)));

        if watchpoints.is_empty() {
            lines.push(Line::from(Span::styled("  (none)", dim_style)));
        } else {
            for bp in &watchpoints {
                let bp_style = if bp.enabled {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    dim_style
                };
                let flag = if bp.enabled { "●" } else { "○" };
                lines.push(Line::from(vec![
                    Span::styled(format!("  {flag} "), bp_style),
                    Span::styled(format!("#{:<3}", bp.id), dim_style),
                    Span::styled(format!("${:04X}", bp.address), default_val_style),
                    Span::styled(format!(" [{}]", bp.kind.label()), bp_style),
                ]));
            }
        }

        // Stack view
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("Stack", heading_style)));

        if let (Some(sp), Some(stack_mem)) = (vs.sp, &vs.stack_memory) {
            let sp_addr = 0x0100u16 + u16::from(sp);
            lines.push(Line::from(vec![
                Span::styled("  SP  ", label_style),
                Span::styled(
                    format!("${sp:02X}"),
                    val_style!(vs.sp, prev.and_then(|p| p.sp)),
                ),
                Span::styled(format!("  →${sp_addr:04X}"), dim_style),
            ]));

            // Show up to 5 entries above SP (the used stack), from top (SP+1) downward
            let top = 0x01FFu16;
            let stack_top_addr = sp_addr.saturating_add(1);
            if stack_top_addr > top {
                lines.push(Line::from(Span::styled("  (empty)", dim_style)));
            } else {
                let max_entries = 5usize;
                let entries_available = (top - stack_top_addr + 1) as usize;
                let count = max_entries.min(entries_available);
                for i in 0..count {
                    let entry_addr = stack_top_addr + i as u16;
                    let byte_idx = (entry_addr - 0x0100) as usize;
                    let byte = stack_mem.get(byte_idx).copied();
                    let prev_byte = prev
                        .and_then(|p| p.stack_memory.as_deref())
                        .and_then(|m| m.get(byte_idx).copied());
                    let is_top = i == 0;
                    let addr_span = Span::styled(format!("  ${entry_addr:04X}  "), dim_style);
                    let val_span = match byte {
                        Some(b) => {
                            Span::styled(format!("${b:02X}"), val_style!(Some(b), prev_byte))
                        }
                        None => Span::styled("??", dim_style),
                    };
                    if is_top {
                        lines.push(Line::from(vec![
                            addr_span,
                            val_span,
                            Span::styled("  ← top", dim_style),
                        ]));
                    } else {
                        lines.push(Line::from(vec![addr_span, val_span]));
                    }
                }
                if entries_available > max_entries {
                    lines.push(Line::from(Span::styled(
                        format!("  … {} more", entries_available - max_entries),
                        dim_style,
                    )));
                }
            }
        } else {
            lines.push(Line::from(Span::styled("  (no data)", dim_style)));
        }

        lines.extend([
            Line::from(""),
            Line::from(Span::styled("Controls", heading_style)),
            Line::from(vec![
                Span::styled("  F9  ", label_style),
                Span::styled("Continue", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  F4  ", label_style),
                Span::styled("Run to cursor", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  F2  ", label_style),
                Span::styled("Toggle breakpoint", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  S-F2", label_style),
                Span::styled("Toggle breakpoint...", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  F6  ", label_style),
                Span::styled("Watchpoint...", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  m   ", label_style),
                Span::styled("change memory dump address", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  F7  ", label_style),
                Span::styled("Step into", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  F8  ", label_style),
                Span::styled("Step over", dim_style),
            ]),
            Line::from(vec![
                Span::styled("  S-F8", label_style),
                Span::styled("Step out", dim_style),
            ]),
        ]);

        let is_c64_or_128 =
            app_state.settings.system == System::C64 || app_state.settings.system == System::C128;
        let is_vic20 = app_state.settings.system == System::Vic20;
        let is_plus4 = app_state.settings.system == System::Plus4;

        let (stack_rect, hw_rect) = if debugger_area.width > 50 {
            let ch = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(debugger_area);
            (ch[0], Some(ch[1]))
        } else {
            (debugger_area, None)
        };

        let para = Paragraph::new(lines);
        f.render_widget(para, stack_rect);

        if let Some(hr) = hw_rect {
            let mut right_lines: Vec<Line> = Vec::new();

            right_lines.push(Line::from(Span::styled("6502 Vectors", heading_style)));
            if let Some(vecs) = &vs.vectors
                && vecs.len() >= 6
            {
                let prev_vecs = prev.and_then(|p| p.vectors.as_deref());
                let np = |i: usize, j: usize| {
                    prev_vecs.and_then(|v| {
                        if v.len() >= 6 {
                            Some(u16::from_le_bytes([v[i], v[j]]))
                        } else {
                            None
                        }
                    })
                };

                let nmi = u16::from_le_bytes([vecs[0], vecs[1]]);
                let res = u16::from_le_bytes([vecs[2], vecs[3]]);
                let irq = u16::from_le_bytes([vecs[4], vecs[5]]);
                right_lines.push(Line::from(vec![
                    Span::styled("  NMI  ", label_style),
                    Span::styled(format!("${nmi:04X}"), val_style!(Some(nmi), np(0, 1))),
                ]));
                right_lines.push(Line::from(vec![
                    Span::styled("  RES  ", label_style),
                    Span::styled(format!("${res:04X}"), val_style!(Some(res), np(2, 3))),
                ]));
                right_lines.push(Line::from(vec![
                    Span::styled("  IRQ  ", label_style),
                    Span::styled(format!("${irq:04X}"), val_style!(Some(irq), np(4, 5))),
                ]));
            }

            if is_vic20 {
                right_lines.push(Line::from(""));
                right_lines.push(Line::from(Span::styled(
                    "VIC-I Registers ($9000)",
                    heading_style,
                )));

                if let Some(io_mem) = &vs.io_memory {
                    let prev_io = prev.and_then(|p| p.io_memory.as_deref());
                    for i in 0..2 {
                        let row_addr = 0x9000u16 + (i * 8) as u16;
                        let start_idx = i * 8;
                        let end_idx = (start_idx + 8).min(16).min(io_mem.len());
                        if start_idx < io_mem.len() {
                            let mut spans =
                                vec![Span::styled(format!("  ${row_addr:04X}  "), dim_style)];
                            for (j, &b) in io_mem
                                .iter()
                                .enumerate()
                                .skip(start_idx)
                                .take(end_idx - start_idx)
                            {
                                let prev_b = prev_io.and_then(|p| p.get(j).copied());
                                spans.push(Span::styled(
                                    format!("{b:02X} "),
                                    val_style!(Some(b), prev_b),
                                ));
                            }
                            right_lines.push(Line::from(spans));
                        }
                    }
                } else {
                    right_lines.push(Line::from(Span::styled(
                        "Hardware IO unavailable",
                        dim_style,
                    )));
                }
            } else if is_plus4 {
                right_lines.push(Line::from(""));
                right_lines.push(Line::from(Span::styled(
                    "TED Registers ($FF00)",
                    heading_style,
                )));

                if let Some(io_mem) = &vs.io_memory {
                    let prev_io = prev.and_then(|p| p.io_memory.as_deref());
                    // TED: $FF00–$FF3F = 64 bytes, 8 rows of 8
                    for i in 0..8 {
                        let row_addr = 0xFF00u16 + (i * 8) as u16;
                        let start_idx = i * 8;
                        let end_idx = (start_idx + 8).min(io_mem.len());
                        if start_idx < io_mem.len() {
                            let mut spans =
                                vec![Span::styled(format!("  ${row_addr:04X}  "), dim_style)];
                            for (j, &b) in io_mem
                                .iter()
                                .enumerate()
                                .skip(start_idx)
                                .take(end_idx - start_idx)
                            {
                                let prev_b = prev_io.and_then(|p| p.get(j).copied());
                                spans.push(Span::styled(
                                    format!("{b:02X} "),
                                    val_style!(Some(b), prev_b),
                                ));
                            }
                            right_lines.push(Line::from(spans));
                        }
                    }
                } else {
                    right_lines.push(Line::from(Span::styled(
                        "Hardware IO unavailable",
                        dim_style,
                    )));
                }
            } else if is_c64_or_128 {
                right_lines.push(Line::from(""));
                right_lines.push(Line::from(Span::styled(
                    "6510/8502 Registers",
                    heading_style,
                )));
                if let Some(zp) = &vs.zp00_01
                    && zp.len() >= 2
                {
                    let prev_zp = prev.and_then(|p| p.zp00_01.as_deref());
                    let p_reg00 = prev_zp.and_then(|z| z.first().copied());
                    let p_reg01 = prev_zp.and_then(|z| z.get(1).copied());

                    right_lines.push(Line::from(vec![
                        Span::styled("  $00  ", label_style),
                        Span::styled(format!("${:02X}", zp[0]), val_style!(Some(zp[0]), p_reg00)),
                        Span::styled("  (DDR)", dim_style),
                    ]));
                    let reg01 = zp[1];
                    let loram = if reg01 & 0x03 == 0x03 {
                        "BASIC"
                    } else {
                        "LO RAM"
                    };
                    let hiram = if reg01 & 0x02 != 0 {
                        "KERNAL"
                    } else {
                        "HI RAM"
                    };
                    let charen = if reg01 & 0x04 != 0 { "I/O" } else { "CHAR ROM" };
                    let bits_str = format!("{loram}|{hiram}|{charen}");
                    right_lines.push(Line::from(vec![
                        Span::styled("  $01  ", label_style),
                        Span::styled(format!("${reg01:02X}  "), val_style!(Some(reg01), p_reg01)),
                        Span::styled(bits_str, dim_style),
                    ]));
                }
                right_lines.push(Line::from(""));
                if let Some(io_mem) = &vs.io_memory {
                    let cia1 = CiaState::decode(io_mem, 0xDC00 - 0xD000);
                    let cia2 = CiaState::decode(io_mem, 0xDD00 - 0xD000);

                    let prev_io = prev.and_then(|p| p.io_memory.as_deref());
                    let p_cia1 = prev_io.map(|m| CiaState::decode(m, 0xDC00 - 0xD000));
                    let p_cia2 = prev_io.map(|m| CiaState::decode(m, 0xDD00 - 0xD000));

                    right_lines.push(Line::from(Span::styled("VIC-II Registers", heading_style)));

                    for i in 0..7 {
                        let row_addr = 0xD000 + (i * 8) as u16;
                        let start_idx = (i * 8) as usize;
                        let end_idx = (start_idx + 8).min(49);

                        if start_idx < io_mem.len() {
                            let mut spans =
                                vec![Span::styled(format!("  ${row_addr:04X}  "), dim_style)];
                            for j in start_idx..end_idx {
                                if j < io_mem.len() {
                                    let b = io_mem[j];
                                    let prev_b = prev_io.and_then(|p| p.get(j).copied());
                                    let style = val_style!(Some(b), prev_b);
                                    spans.push(Span::styled(format!("{b:02X} "), style));
                                }
                            }
                            right_lines.push(Line::from(spans));
                        }
                    }

                    right_lines.push(Line::from(""));
                    right_lines.push(Line::from(Span::styled("CIA 1 ($DC00)", heading_style)));
                    right_lines.push(Line::from(vec![
                        Span::styled("  PRA   ", label_style),
                        Span::styled(
                            format!("${:02X} (Joy2/P1)", cia1.pra),
                            val_style!(Some(cia1.pra), p_cia1.as_ref().map(|c| c.pra)),
                        ),
                    ]));
                    right_lines.push(Line::from(vec![
                        Span::styled("  PRB   ", label_style),
                        Span::styled(
                            format!("${:02X} (Joy1/P2)", cia1.prb),
                            val_style!(Some(cia1.prb), p_cia1.as_ref().map(|c| c.prb)),
                        ),
                    ]));

                    right_lines.push(Line::from(""));
                    right_lines.push(Line::from(Span::styled("CIA 2 ($DD00)", heading_style)));
                    right_lines.push(Line::from(vec![
                        Span::styled("  PRA   ", label_style),
                        Span::styled(
                            format!("${:02X} (VIC Bank)", cia2.pra),
                            val_style!(Some(cia2.pra), p_cia2.as_ref().map(|c| c.pra)),
                        ),
                    ]));
                } else {
                    right_lines.push(Line::from(Span::styled(
                        "Hardware IO unavailable",
                        dim_style,
                    )));
                }
            }

            let r_para = Paragraph::new(right_lines);
            f.render_widget(r_para, hr);
        }
    }

    fn handle_input(
        &mut self,
        key: KeyEvent,
        _app_state: &mut AppState,
        _ui_state: &mut UIState,
    ) -> WidgetResult {
        // Require `key.modifiers.is_empty()` so `Ctrl+M` / `Alt+M` fall through to global handling.
        if key.code == KeyCode::Char('m') && key.modifiers.is_empty() {
            WidgetResult::Action(AppAction::ViceMemoryDumpDialog)
        } else {
            WidgetResult::Ignored
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Cell;

    #[test]
    fn test_debugger_view_handle_input_ignored() {
        let mut view = DebuggerView;
        let mut app_state = AppState::new();
        let mut ui_state = UIState::new(Theme::default());

        let key1 = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        assert_eq!(
            view.handle_input(key1, &mut app_state, &mut ui_state),
            WidgetResult::Ignored
        );

        let key_m = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE);
        assert_eq!(
            view.handle_input(key_m, &mut app_state, &mut ui_state),
            WidgetResult::Action(AppAction::ViceMemoryDumpDialog)
        );

        let key_ctrl_m = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL);
        assert_eq!(
            view.handle_input(key_ctrl_m, &mut app_state, &mut ui_state),
            WidgetResult::Ignored
        );

        let key2 = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(
            view.handle_input(key2, &mut app_state, &mut ui_state),
            WidgetResult::Ignored
        );
    }

    #[test]
    fn test_debugger_view_render_high_dump_address_does_not_overflow() {
        let view = DebuggerView;
        let mut app_state = AppState::new();
        app_state.vice_state.connected = true;
        app_state.vice_state.live_memory = Some(vec![0xEA; 64]);
        app_state.vice_state.dump_address = Some(Addr(0xFFC8).into());
        app_state.vice_state.dump_memory = Some(vec![0x42; 64]);

        let mut ui_state = UIState::new(Theme::default());
        ui_state.active_pane = ActivePane::Debugger;

        let area = Rect::new(0, 0, 100, 30);
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        terminal
            .draw(|f| {
                view.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing initial debugger dump should succeed");

        // Also verify $FFD0 wraps around $FFFF -> $0000 -> $0008 without overflow.
        app_state.vice_state.dump_address = Some(Addr(0xFFD0).into());
        terminal
            .draw(|f| {
                view.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing wrapped debugger dump should succeed");

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect();
        for expected_row in ["$FFD0", "$FFF8", "$0000", "$0008"] {
            assert!(
                rendered.contains(expected_row),
                "Expected wrapped dump row {expected_row} in rendered debugger view"
            );
        }
    }

    #[test]
    fn test_debugger_view_render_preserves_flash_and_caches_live_disasm() {
        let view = DebuggerView;
        let mut app_state = AppState::new();
        app_state.vice_state.connected = true;
        app_state.vice_state.running = false;
        app_state.vice_state.live_memory_start = 0x0800;
        app_state.vice_state.live_memory = Some(vec![0xEA, 0x60]);

        let mut ui_state = UIState::new(Theme::default());
        ui_state.debugger_flash_remaining = 5;

        let area = Rect::new(0, 0, 80, 30);
        let backend = TestBackend::new(80, 30);
        let mut terminal = Terminal::new(backend).expect("creating test terminal should succeed");

        terminal
            .draw(|f| {
                view.render(f, area, &app_state, &mut ui_state);
            })
            .expect("drawing paused debugger view should succeed");

        assert_eq!(ui_state.debugger_flash_remaining, 5);
        assert!(ui_state.debugger_disasm_cache.is_some());
    }
}
