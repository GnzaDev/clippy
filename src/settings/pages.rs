//! Páginas de la ventana principal: navegación, Inicio (grabación y audio), Atajos y General.

use std::time::SystemTime;

use eframe::egui::{self, Align, Layout, Margin, RichText};

use crate::app::autostart;
use crate::app::keys::hotkey_name;
use crate::app::mode::{post_tray, Mode, WM_RECORD};
use crate::app::update;
use crate::config::{CaptureMode, GlobalAction, MAX_MBPS, MAX_SECONDS, MIN_MBPS, MIN_SECONDS, RESOLUTIONS};
use crate::i18n::{tr, trf, Lang, Language};

use crate::log::app_dir;
use crate::record::{audio, Device, CPU_MAX_FPS, CPU_MAX_SHORT};
use crate::ui_kit::sound;
use crate::ui_kit::theme::*;
use crate::ui_kit::window::open_folder;

use super::{capture_hint, Page, SettingsApp, LABEL_W};

/// Ancho del contenido desde el cual Grabación se parte en dos columnas (abajo, se apila).
const TWO_COLUMNS_W: f32 = 1000.0;
/// Alto mínimo de la fila de arriba de Inicio (tecla y pantalla completa), para que las dos tarjetas queden parejas.
const HOME_ROW_MIN_H: f32 = 150.0;
/// Clips que muestra "Clips recientes".
const RECENT_CLIPS: usize = 4;
/// Hueco entre las tarjetas de clips.
const CLIP_GAP: f32 = 12.0;

pub(super) fn page_title(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.label(RichText::new(title).family(bold()).size(26.0).color(TEXT));
    ui.label(RichText::new(sub).color(MUTED));
    ui.add_space(20.0);
}

/// Calidades de video de un toque (Mbps, nombre): baja, media y alta.
fn quality_levels() -> [(u32, &'static str); 3] {
    [(15, tr!("Baja", "Low", "Baixa")), (30, tr!("Media", "Medium", "Média")), (60, tr!("Alta", "High", "Alta"))]
}

fn capture_options() -> [(CaptureMode, &'static str); 2] {
    [
        (CaptureMode::Screen, tr!("Toda la pantalla", "Whole screen", "Tela inteira")),
        (CaptureMode::GamesOnly, tr!("Solo juegos", "Games only", "Só jogos")),
    ]
}

impl SettingsApp {
    /// Barra lateral: logo, estado de la grabación, secciones y acceso al editor.
    pub(super) fn nav(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            app_mark(ui, 28.0);
            ui.label(RichText::new("Clippy").family(bold()).size(20.0).color(TEXT));
            // Identidad del fork, igual que "Modificado por gnz" en Acerca de.
            ui.label(RichText::new("× gnz").size(14.0).color(MUTED));
        });
        ui.add_space(16.0);

        egui::Frame::none().fill(CARD).stroke(egui::Stroke::new(1.0_f32, LINE)).rounding(RADIUS_SUB).inner_margin(Margin::same(14.0)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if self.main_running {
                // Si no puede grabar se ve acá, en todas las páginas, con el motivo (la bandeja avisa una sola vez).
                let error = self.record_error();
                ui.horizontal(|ui| {
                    let (txt, col) = if error.is_some() {
                        (tr!("No puede grabar", "Can't record", "Não consegue gravar"), DANGER)
                    } else if self.cfg.enabled {
                        (tr!("Grabando", "Recording", "Gravando"), TEXT)
                    } else {
                        (tr!("En pausa", "Paused", "Pausado"), MUTED)
                    };
                    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, col);
                    ui.label(RichText::new(txt).family(bold()).color(col));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        toggle(ui, &mut self.cfg.enabled).on_hover_text(if self.cfg.enabled { tr!("Pausar", "Pause", "Pausar") } else { tr!("Reanudar", "Resume", "Retomar") });
                    });
                });
                let sub = if let Some(e) = error {
                    trf!("{e} Clippy vuelve a intentar solo.", "{e} Clippy keeps trying by itself.", "{e} O Clippy tenta de novo sozinho.")
                } else if self.cfg.enabled {
                    let (key, secs) = (hotkey_name(self.cfg.hotkey_vk, self.cfg.hotkey_mods), fmt_secs(self.cfg.seconds));
                    trf!("{key} · últimos {secs}", "{key} · last {secs}", "{key} · últimos {secs}")
                } else {
                    tr!("No se está guardando nada", "Nothing is being saved", "Nada está sendo salvo").into()
                };
                ui.add(egui::Label::new(RichText::new(sub).size(12.5).color(MUTED)).wrap());
            } else {
                ui.label(RichText::new(tr!("La grabadora está cerrada", "The recorder is closed", "O gravador está fechado")).color(TEXT));
                ui.add_space(4.0);
                if wide_button(ui, tr!("Iniciar grabadora", "Start recorder", "Iniciar gravador"), Kind::Primary, 34.0).clicked() {
                    Mode::Tray { background: false }.launch();
                }
            }
        });
        ui.add_space(16.0);

        for (page, label) in [
            (Page::Home, tr!("Inicio", "Home", "Início")),
            (Page::Recording, tr!("Grabación", "Recording", "Gravação")),
            (Page::Keys, tr!("Atajos", "Shortcuts", "Atalhos")),
            (Page::General, tr!("General", "General", "Geral")),
        ] {
            if nav_item(ui, label, self.page == page).clicked() {
                self.page = page;
                self.end_capture();
            }
        }

        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if wide_button(ui, tr!("Salir de Clippy", "Quit Clippy", "Sair do Clippy"), Kind::Danger, 36.0)
                .on_hover_text(tr!("Deja de grabar y cierra todo", "Stops recording and closes everything", "Para de gravar e fecha tudo"))
                .clicked()
            {
                self.confirm_quit = true;
            }
            ui.add_space(14.0);
            divider(ui);
            ui.add_space(14.0);
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let w = ui.available_width();
                if icon_button(ui, Glyph::Folder, tr!("Carpeta de clips", "Clips folder", "Pasta de clipes"), Kind::Secondary, egui::vec2(w, 36.0)).clicked() {
                    open_folder(&self.cfg.output_dir);
                }
                // Un solo botón principal: con la grabadora cerrada, lo principal es abrirla.
                let editor = if self.main_running { Kind::Primary } else { Kind::Secondary };
                if icon_button(ui, Glyph::Film, tr!("Abrir editor", "Open editor", "Abrir editor"), editor, egui::vec2(w, 42.0)).clicked() {
                    Mode::Editor(None).launch();
                }
                self.update_button(ui);
            });
        });
    }

    /// Por qué no puede grabar (solo con la grabadora andando y sin pausa).
    fn record_error(&self) -> Option<String> {
        self.recorder.error.clone().filter(|_| self.main_running && self.cfg.enabled)
    }

    /// Nombre de la salida de audio elegida.
    fn output_name(&self) -> String {
        if self.cfg.output_device.is_empty() {
            tr!("Predeterminado", "Default", "Padrão").to_string()
        } else {
            self.outputs
                .iter()
                .find(|(id, _)| *id == self.cfg.output_device)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| tr!("Salida desconectada", "Output disconnected", "Saída desconectada").into())
        }
    }

    /// El bitrate se elige a mano (no coincide con una calidad fija, o se eligió "Personalizada").
    fn custom_quality(&self) -> bool {
        self.custom_quality || !quality_levels().iter().any(|&(m, _)| m == self.cfg.bitrate_mbps)
    }

    /// Resumen de solo lectura: la tecla, cómo se graba y el editor. Nada se configura acá.
    pub(super) fn home_page(&mut self, ui: &mut egui::Ui) {
        page_title(ui, tr!("Inicio", "Home", "Início"), tr!("Un vistazo a cómo se guardan tus clips.", "A glance at how your clips are saved.", "Um resumo de como seus clipes são salvos."));
        // Lo primero que se busca: con qué tecla se guarda un clip. Va arriba y se cambia ahí mismo.
        self.home_top(ui);
        ui.add_space(GAP);
        self.recording_summary(ui);
        self.recent_clips(ui);
    }

    /// La tecla (2/3) junto a "Pantalla completa" (1/3); si no hay lugar, una arriba de la otra.
    /// "Pantalla completa" solo aparece con la grabadora andando y sin pausa.
    fn home_top(&mut self, ui: &mut egui::Ui) {
        if !(self.main_running && self.cfg.enabled) {
            return self.clip_key_hero(ui);
        }
        let w = ui.available_width();
        if w < TWO_COLUMNS_W {
            self.clip_key_hero(ui);
            ui.add_space(GAP);
            return self.screen_record_card(ui);
        }
        let key_w = ((w - GAP) * 2.0 / 3.0).floor();
        // Cada tarjeta en su columna, de arriba hacia abajo y con ancho fijo: si heredan el
        // `horizontal` de la fila, ponen todo en línea y se salen del panel.
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let column = |ui: &mut egui::Ui, width: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
                ui.allocate_ui_with_layout(egui::vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(width);
                    add(ui);
                });
            };
            column(ui, key_w, &mut |ui| self.clip_key_hero(ui));
            column(ui, w - GAP - key_w, &mut |ui| self.screen_record_card(ui));
        });
    }

    /// Grabación: toda la configuración de cómo se graba. Dos columnas si hay lugar, una si no.
    pub(super) fn recording_page(&mut self, ui: &mut egui::Ui) {
        page_title(
            ui,
            tr!("Grabación", "Recording", "Gravação"),
            tr!(
                "Qué se graba, con qué calidad y dónde se guardan los clips.",
                "What is recorded, at what quality and where clips are saved.",
                "O que é gravado, com que qualidade e onde os clipes são salvos."
            ),
        );
        if ui.available_width() >= TWO_COLUMNS_W {
            ui.spacing_mut().item_spacing.x = GAP;
            ui.columns(2, |cols| {
                self.video_section(&mut cols[0]);
                self.audio_section(&mut cols[1]);
                self.folder_section(&mut cols[1]);
            });
        } else {
            self.video_section(ui);
            self.audio_section(ui);
            self.folder_section(ui);
        }
    }

    /// Cómo se graba, en cuatro casillas, con un atajo a Grabación para cambiarlo.
    fn recording_summary(&mut self, ui: &mut egui::Ui) {
        let mut edit = false;
        let right = |ui: &mut egui::Ui| edit = button(ui, tr!("Editar", "Edit", "Editar"), Kind::Secondary).clicked();
        section_with(ui, tr!("Cómo se graba", "How it's recorded", "Como é gravado"), right, |ui| {
            if let Some(e) = self.record_error() {
                let msg = trf!("No puede grabar: {e}", "Can't record: {e}", "Não consegue gravar: {e}");
                ui.add(egui::Label::new(RichText::new(msg).color(DANGER)).wrap());
            }
            let what = capture_options().iter().find(|(m, _)| *m == self.cfg.capture_mode).map_or("", |(_, l)| l);
            let level = match quality_levels().iter().find(|&&(m, _)| m == self.cfg.bitrate_mbps).filter(|_| !self.custom_quality) {
                Some((_, name)) => name.to_string(),
                None => format!("{} Mbps", self.cfg.bitrate_mbps),
            };
            let fps = self.cfg.fps;
            let quality = format!("{level} · {fps} fps");
            let mic = if self.cfg.mic_audio { tr!("Prendido", "On", "Ligado") } else { tr!("Apagado", "Off", "Desligado") };
            let tiles = [
                (tr!("Qué", "What", "O quê"), what.to_string()),
                (tr!("Calidad", "Quality", "Qualidade"), quality),
                (tr!("Audio", "Audio", "Áudio"), self.output_name()),
                (tr!("Micrófono", "Microphone", "Microfone"), mic.to_string()),
            ];
            ui.columns(tiles.len(), |cols| {
                for (col, (label, value)) in cols.iter_mut().zip(&tiles) {
                    stat_tile(col, label, value);
                }
            });
        });
        if edit {
            self.page = Page::Recording;
            self.end_capture();
        }
    }

    /// Versión nueva: un botón más al pie de la barra lateral, del tamaño de los otros (como en
    /// Discord o Medal), no un cartel. La bandeja ya avisa con una notificación.
    fn update_button(&mut self, ui: &mut egui::Ui) {
        let Some((v, _)) = self.update.clone() else { return };
        let busy = self.update_busy();
        // El pie se arma de abajo hacia arriba: lo primero que se agrega queda abajo del botón.
        if let Some(Err(e)) = self.update_status.lock().unwrap().clone() {
            let msg = trf!("No se pudo actualizar: {e}", "Couldn't update: {e}", "Não foi possível atualizar: {e}");
            ui.add(egui::Label::new(RichText::new(msg).size(12.0).color(DANGER)).wrap());
        }
        let label = if busy {
            trf!("Bajando la {v}…", "Downloading {v}…", "Baixando a {v}…")
        } else {
            trf!("Actualizar a {v}", "Update to {v}", "Atualizar para {v}")
        };
        let cur = update::current();
        let tip = trf!("Tenés la {cur}.", "You have {cur}.", "Você tem a {cur}.");
        let size = egui::vec2(ui.available_width(), 36.0);
        let r = ui.add_enabled_ui(!busy, |ui| icon_button(ui, Glyph::Download, &label, Kind::Secondary, size)).inner;
        // Primero se confirma, viendo qué trae la versión nueva.
        if r.on_hover_text(&tip).on_disabled_hover_text(&tip).clicked() {
            self.confirm_update = Some((v.clone(), update::notes(&v)));
        }
    }

    /// Tarjeta principal: la tecla para guardar clips, dibujada como una tecla que se toca para cambiar.
    fn clip_key_hero(&mut self, ui: &mut egui::Ui) {
        let a = GlobalAction::SaveClip;
        let (vk, mods) = self.cfg.hotkey(a);
        let waiting = self.capturing == Some(a);
        hero_card(ui, |ui| {
                ui.set_min_height(HOME_ROW_MIN_H);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 22.0;
                    let text = if waiting { tr!("Apretá…", "Press…", "Aperte…").to_string() } else { hotkey_name(vk, mods) };
                    let tip = tr!("Tocá para cambiar la tecla", "Click to change the key", "Clique para mudar a tecla");
                    if keycap(ui, &text, waiting).on_hover_text(tip).clicked() {
                        self.start_capture(a);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.add_space(4.0);
                        let title = tr!("Tu tecla para guardar clips", "Your key to save clips", "Sua tecla para salvar clipes");
                        ui.label(RichText::new(title).family(bold()).size(20.0).color(TEXT));
                        let sub = if waiting {
                            let hint = capture_hint();
                            trf!("Apretá la tecla nueva. {hint}", "Press the new key. {hint}", "Aperte a tecla nova. {hint}")
                        } else {
                            let (key, secs) = (hotkey_name(vk, mods), fmt_secs(self.cfg.seconds));
                            trf!(
                                "Apretá {key} en cualquier momento, incluso en el juego, y se guardan los últimos {secs}.",
                                "Press {key} at any time, even in game, and the last {secs} are saved.",
                                "Aperte {key} a qualquer momento, até no jogo, e os últimos {secs} são salvos."
                            )
                        };
                        ui.add(egui::Label::new(RichText::new(sub).color(MUTED)).wrap());
                        let note = match &self.global_note {
                            Some(n) if !waiting => n.clone(),
                            _ => tr!("Tocá la tecla para cambiarla.", "Click the key to change it.", "Clique na tecla para mudá-la.").to_string(),
                        };
                        ui.label(RichText::new(note).size(12.5).color(MUTED));
                    });
                });
            });
    }

    /// "Clips recientes": los últimos clips con su miniatura (se abren en el editor) y cuántos hay en total.
    /// Las portadas las decodifica el lector del editor en segundo plano: llegan solas y recién ahí se repinta.
    fn recent_clips(&mut self, ui: &mut egui::Ui) {
        let (mut all, mut open) = (false, None);
        let right = |ui: &mut egui::Ui| all = button(ui, tr!("Ver todos", "See all", "Ver todos"), Kind::Secondary).clicked();
        section_with(ui, tr!("Clips recientes", "Recent clips", "Clipes recentes"), right, |ui| {
            let Some(newest) = self.clips.first() else {
                let key = hotkey_name(self.cfg.hotkey_vk, self.cfg.hotkey_mods);
                let msg = trf!(
                    "Apretá {key} en un juego para guardar tu primer clip",
                    "Press {key} in a game to save your first clip",
                    "Aperte {key} em um jogo para salvar seu primeiro clipe"
                );
                ui.label(RichText::new(msg).color(MUTED));
                return;
            };
            let (count, when) = (fmt_count(self.clips.len()), ago(newest.modified));
            let info = match self.clips.len() {
                1 => trf!("{count} clip guardado · el último {when}", "{count} saved clip · the last one {when}", "{count} clipe salvo · o último {when}"),
                _ => trf!("{count} clips guardados · el último {when}", "{count} saved clips · the last one {when}", "{count} clipes salvos · o último {when}"),
            };
            ui.label(RichText::new(info).color(TEXT));
            let recent = &self.clips[..self.clips.len().min(RECENT_CLIPS)];
            for a in recent {
                self.loader.want_cover(&a.path, (a.size, a.modified));
            }
            let w = ((ui.available_width() - CLIP_GAP * (RECENT_CLIPS - 1) as f32) / RECENT_CLIPS as f32).floor();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = CLIP_GAP;
                for a in recent {
                    let (cover, duration) = {
                        let info = self.loader.info.lock().unwrap();
                        let i = info.get(&a.path);
                        (i.and_then(|i| i.cover.clone()), i.and_then(|i| i.probe.as_ref()).map(|p| fmt_clock((p.duration / 10_000_000) as u64)))
                    };
                    if clip_card(ui, w, cover.as_ref(), duration.as_deref(), &a.title, &ago(a.modified)).clicked() {
                        open = Some(a.path.clone());
                    }
                }
            });
        });
        if all {
            Mode::Editor(None).launch();
        } else if let Some(path) = open {
            Mode::Editor(Some(path)).launch();
        }
    }

    pub(super) fn about_section(&mut self, ui: &mut egui::Ui) {
        section(ui, tr!("Acerca de", "About", "Sobre"), |ui| {
            row(ui, tr!("Versión", "Version", "Versão"), LABEL_W, |ui| {
                let version = env!("CARGO_PKG_VERSION");
                ui.label(RichText::new(trf!(
                    "Clippy {version} · Modificado por gnz",
                    "Clippy {version} · Modified by gnz",
                    "Clippy {version} · Modificado por gnz"
                )).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| match self.update.clone() {
                    Some((v, _)) => {
                        let busy = self.update_busy();
                        let label = if busy {
                            tr!("Actualizando…", "Updating…", "Atualizando…").to_string()
                        } else {
                            trf!("Actualizar a {v}", "Update to {v}", "Atualizar para {v}")
                        };
                        if ui.add_enabled_ui(!busy, |ui| button(ui, &label, Kind::Secondary)).inner.clicked() {
                            self.start_update();
                        }
                    }
                    None => {
                        let label = if self.checking {
                            tr!("Buscando…", "Checking…", "Verificando…")
                        } else {
                            tr!("Buscar actualizaciones", "Check for updates", "Buscar atualizações")
                        };
                        // Ancho fijo: al pasar a "Buscando…" no se achica ni se corre.
                        let size = egui::vec2(190.0, 0.0);
                        if ui.add_enabled_ui(!self.checking, |ui| button_sized(ui, label, Kind::Secondary, size)).inner.clicked() {
                            self.start_check();
                        }
                    }
                });
            });
            self.finish_check(ui.ctx());
            if let Some(note) = self.check_note.clone() {
                hint(ui, LABEL_W + 8.0, note);
            }
            divider(ui);
            row(ui, tr!("Datos y registro", "Data and log", "Dados e registro"), LABEL_W, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, Glyph::Folder, tr!("Abrir carpeta", "Open folder", "Abrir pasta"), Kind::Secondary, egui::Vec2::ZERO).clicked() {
                        open_folder(&app_dir());
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(app_dir().display().to_string()).color(MUTED)).truncate());
                    });
                });
            });
        });
    }

    /// Grabar la pantalla completa a un archivo aparte: título, qué hace y el botón.
    fn screen_record_card(&mut self, ui: &mut egui::Ui) {
        let (vk, mods) = self.cfg.hotkey(GlobalAction::RecordScreen);
        let key = if vk == 0 { String::new() } else { hotkey_name(vk, mods) };
        let recording = self.recorder.recording;
        let hint_text: String = if recording {
            tr!(
                "Se está guardando todo lo que se ve en el monitor, aparte de los clips.",
                "Everything on the monitor is being saved, separately from clips.",
                "Tudo o que aparece no monitor está sendo salvo, separado dos clipes."
            )
            .into()
        } else if key.is_empty() {
            tr!(
                "Graba todo el monitor a un MP4 aparte, sin límite.",
                "Records the whole monitor to a separate MP4, with no limit.",
                "Grava o monitor inteiro em um MP4 separado, sem limite."
            )
            .into()
        } else {
            trf!(
                "Graba todo el monitor a un MP4 aparte, sin límite. {key} prende y apaga.",
                "Records the whole monitor to a separate MP4, with no limit. {key} turns it on and off.",
                "Grava o monitor inteiro em um MP4 separado, sem limite. {key} liga e desliga."
            )
        };
        card(ui, |ui| {
            ui.set_min_height(HOME_ROW_MIN_H);
            ui.label(RichText::new(tr!("Pantalla completa", "Full screen", "Tela inteira")).family(bold()).size(17.0).color(TEXT));
            ui.add(egui::Label::new(RichText::new(hint_text).color(MUTED)).wrap());
            let (label, kind) = if recording {
                (tr!("Terminar grabación", "Stop recording", "Encerrar gravação"), Kind::Danger)
            } else {
                (tr!("Grabar pantalla completa", "Record full screen", "Gravar tela inteira"), Kind::Secondary)
            };
            if wide_button(ui, label, kind, 36.0).clicked() {
                post_tray(WM_RECORD, 0);
            }
        });
    }

    /// Columna "Video": qué se graba, cuánto, con qué calidad, y una línea con el codificador y la memoria.
    fn video_section(&mut self, ui: &mut egui::Ui) {
        section(ui, tr!("Video", "Video", "Vídeo"), |ui| {
            setting_list(ui, |ui| {
                let games = self.cfg.capture_mode == CaptureMode::GamesOnly;
                setting_row(
                    ui,
                    tr!("Qué se graba", "What's recorded", "O que é gravado"),
                    if games {
                        tr!("Solo el juego en pantalla completa", "Only the fullscreen game", "Só o jogo em tela cheia")
                    } else {
                        tr!("Monitor del juego o ventana activa", "Game's monitor or active window", "Monitor do jogo ou janela ativa")
                    },
                    if games {
                        tr!(
                            "Graba solo el juego en pantalla completa, en el monitor donde esté. Si lo minimizás o lo tapás con otra ventana, esa parte del clip queda en negro y no se ve tu escritorio.",
                            "Records only the fullscreen game, on whichever monitor it's on. If you minimize it or cover it with another window, that part of the clip goes black and your desktop isn't shown.",
                            "Grava só o jogo em tela cheia, no monitor onde ele estiver. Se você minimizá-lo ou cobri-lo com outra janela, essa parte do clipe fica preta e sua área de trabalho não aparece."
                        )
                    } else {
                        tr!(
                            "Graba todo lo que se ve en el monitor del juego (sin juego, el de la ventana activa): juegos, escritorio y otras ventanas.",
                            "Records everything on the game's monitor (with no game, the active window's): games, desktop and other windows.",
                            "Grava tudo o que aparece no monitor do jogo (sem jogo, o da janela ativa): jogos, área de trabalho e outras janelas."
                        )
                    },
                    false,
                    |ui| {
                        seg(ui, &mut self.cfg.capture_mode, &capture_options());
                    },
                );
                let max = self.cfg.max_seconds();
                let secs = fmt_secs(self.cfg.seconds);
                let mut full = trf!(
                    "Guarda los últimos {secs} antes de apretar la tecla.",
                    "Saves the last {secs} before you press the key.",
                    "Salva os últimos {secs} antes de você apertar a tecla."
                );
                let mut desc = tr!("Lo que se guarda al apretar la tecla", "What's saved when you press the key", "O que é salvo ao apertar a tecla").to_string();
                if max < MAX_SECONDS {
                    let max = fmt_secs(max);
                    full += &trf!(
                        " Con esta calidad y la RAM de tu PC, llega hasta {max}.",
                        " With this quality and your PC's RAM, it goes up to {max}.",
                        " Com esta qualidade e a RAM do seu PC, vai até {max}."
                    );
                    desc = trf!("Hasta {max} con esta calidad y tu RAM", "Up to {max} with this quality and your RAM", "Até {max} com esta qualidade e sua RAM");
                }
                setting_row(ui, tr!("Duración del clip", "Clip length", "Duração do clipe"), &desc, &full, false, |ui| {
                    ui.spacing_mut().slider_width = (ui.available_width() - 104.0).max(80.0);
                    ui.add(
                        egui::Slider::new(&mut self.cfg.seconds, MIN_SECONDS..=max)
                            .step_by(5.0)
                            .custom_formatter(|v, _| fmt_secs(v as u32)),
                    );
                });
                setting_row(
                    ui,
                    tr!("Calidad", "Quality", "Qualidade"),
                    tr!("Más calidad, clips más pesados", "More quality, heavier clips", "Mais qualidade, clipes mais pesados"),
                    tr!(
                        "Más Mbps, mejor imagen y clips más pesados. A 1080p y 60 fps, 40 a 60 ya se ve muy bien; a 1440p o 4K, conviene 80 o más.",
                        "More Mbps, better image and bigger clips. At 1080p and 60 fps, 40 to 60 already looks great; at 1440p or 4K, go for 80 or more.",
                        "Mais Mbps, imagem melhor e clipes mais pesados. Em 1080p e 60 fps, 40 a 60 já fica ótimo; em 1440p ou 4K, use 80 ou mais."
                    ),
                    false,
                    |ui| {
                        // 0 = "Personalizada": se elige el bitrate a mano.
                        let mut q = if self.custom_quality() { 0 } else { self.cfg.bitrate_mbps };
                        let [low, mid, high] = quality_levels();
                        let opts = [low, mid, high, (0, tr!("Personalizada", "Custom", "Personalizada"))];
                        if seg(ui, &mut q, &opts) {
                            self.custom_quality = q == 0;
                            if q != 0 {
                                self.cfg.bitrate_mbps = q;
                            }
                        }
                    },
                );
                if self.custom_quality() {
                    setting_row(
                        ui,
                        tr!("Bitrate", "Bitrate", "Bitrate"),
                        tr!("Más Mbps, mejor imagen", "More Mbps, better image", "Mais Mbps, imagem melhor"),
                        tr!(
                            "Más Mbps, mejor imagen y clips más pesados. A 1080p y 60 fps, 40 a 60 ya se ve muy bien; a 1440p o 4K, conviene 80 o más.",
                            "More Mbps, better image and bigger clips. At 1080p and 60 fps, 40 to 60 already looks great; at 1440p or 4K, go for 80 or more.",
                            "Mais Mbps, imagem melhor e clipes mais pesados. Em 1080p e 60 fps, 40 a 60 já fica ótimo; em 1440p ou 4K, use 80 ou mais."
                        ),
                        false,
                        |ui| {
                            ui.spacing_mut().slider_width = (ui.available_width() - 104.0).max(80.0);
                            ui.add(egui::Slider::new(&mut self.cfg.bitrate_mbps, MIN_MBPS..=MAX_MBPS).suffix(" Mbps"));
                        },
                    );
                }
                // Más calidad, menos segundos entran en la RAM: se recorta en el mismo cuadro.
                self.cfg.seconds = self.cfg.seconds.min(self.cfg.max_seconds());
                setting_row(
                    ui,
                    tr!("Resolución", "Resolution", "Resolução"),
                    tr!("Con la forma de tu monitor", "Matches your monitor's shape", "No formato do seu monitor"),
                    tr!(
                        "Con la forma de tu monitor: si jugás con resolución estirada, el clip sale estirado como lo ves. Menos resolución, clips más livianos.",
                        "With your monitor's shape: if you play stretched, the clip comes out stretched just as you see it. Lower resolution, lighter clips.",
                        "Com o formato do seu monitor: se você joga com resolução esticada, o clipe sai esticado como você vê. Menos resolução, clipes mais leves."
                    ),
                    false,
                    |ui| {
                        let native = tr!("Como el monitor", "Same as monitor", "Igual ao monitor");
                        let labels = RESOLUTIONS.map(|r| if r == 0 { native.to_string() } else { format!("{r}p") });
                        let opts: Vec<(u32, &str)> = RESOLUTIONS.iter().zip(&labels).map(|(&r, l)| (r, l.as_str())).collect();
                        seg(ui, &mut self.cfg.resolution, &opts);
                    },
                );
                setting_row(
                    ui,
                    tr!("Cuadros por segundo", "Frames per second", "Quadros por segundo"),
                    tr!("120 para jugadas rápidas", "120 for fast plays", "120 para jogadas rápidas"),
                    tr!(
                        "Más cuadros por segundo se ven más fluidos y pesan más. 60 alcanza para casi todo.",
                        "More frames per second look smoother and weigh more. 60 is enough for most things.",
                        "Mais quadros por segundo ficam mais fluidos e pesam mais. 60 basta para quase tudo."
                    ),
                    false,
                    |ui| {
                        seg(ui, &mut self.cfg.fps, &[(30, "30"), (60, "60"), (120, "120")]);
                    },
                );
            });
            self.video_footer(ui);
        });
    }

    /// Una línea de letra chica: con qué se codifica (solo mientras graba), el formato y la memoria.
    /// Si usa el procesador, por qué y qué cambia aparece al pasar el mouse.
    fn video_footer(&self, ui: &mut egui::Ui) {
        let device = self.recorder.device.as_ref().filter(|_| self.main_running && self.cfg.enabled);
        let ram = fmt_bytes(self.cfg.typical_ram_mb() as f64 * 1e6);
        let mut parts = Vec::new();
        if let Some(d) = device {
            parts.push(match d {
                Device::Gpu(Some(v)) => trf!("Placa de video ({v})", "Graphics card ({v})", "Placa de vídeo ({v})"),
                Device::Gpu(None) => tr!("Placa de video", "Graphics card", "Placa de vídeo").into(),
                Device::Cpu => tr!("Procesador", "Processor", "Processador").into(),
            });
        }
        parts.push("MP4 H.264".into());
        parts.push(trf!("Unos {ram} de RAM", "About {ram} of RAM", "Cerca de {ram} de RAM"));
        let mut full = tr!(
            "Video MP4 (H.264): se reproduce en cualquier PC, celular, Discord o WhatsApp. La memoria es aproximada, como la muestra el Administrador de tareas, y sube un poco con más segundos, más calidad o mucho movimiento en pantalla.",
            "MP4 video (H.264): plays on any PC, phone, Discord or WhatsApp. Memory is approximate, as Task Manager shows it, and goes up a bit with more seconds, higher quality or lots of motion on screen.",
            "Vídeo MP4 (H.264): roda em qualquer PC, celular, Discord ou WhatsApp. A memória é aproximada, como o Gerenciador de Tarefas mostra, e sobe um pouco com mais segundos, mais qualidade ou muito movimento na tela."
        )
        .to_string();
        if device == Some(&Device::Cpu) {
            let (p, fps) = (CPU_MAX_SHORT, CPU_MAX_FPS);
            full += "\n\n";
            full += &trf!(
                "Tu placa de video no tiene codificador de video o no se pudo usar, así que Clippy usa el procesador y graba hasta {p}p a {fps} cuadros por segundo para no frenar el juego.",
                "Your graphics card has no video encoder or it couldn't be used, so Clippy uses the processor and records up to {p}p at {fps} frames per second so it doesn't slow down your game.",
                "Sua placa de vídeo não tem codificador de vídeo ou ele não pôde ser usado, então o Clippy usa o processador e grava até {p}p a {fps} quadros por segundo para não deixar o jogo lento."
            );
        }
        ui.add(egui::Label::new(RichText::new(parts.join(" · ")).size(12.5).color(MUTED)).wrap()).on_hover_text(full);
    }

    /// Dónde se guardan los clips: cuántos hay y cuánto pesan, y la ruta en un campo con "Cambiar".
    fn folder_section(&mut self, ui: &mut egui::Ui) {
        section(ui, tr!("Carpeta para los clips", "Folder for clips", "Pasta para os clipes"), |ui| {
            setting_list(ui, |ui| {
                let (count, size) = (fmt_count(self.clips.len()), fmt_bytes(self.clips.iter().map(|a| a.size).sum::<u64>() as f64));
                let desc = match self.clips.len() {
                    1 => trf!("{count} clip · {size}", "{count} clip · {size}", "{count} clipe · {size}"),
                    _ => trf!("{count} clips · {size}", "{count} clips · {size}", "{count} clipes · {size}"),
                };
                let path = self.cfg.output_dir.display().to_string();
                setting_row(ui, tr!("Carpeta", "Folder", "Pasta"), &desc, tr!("Dónde se guardan", "Where they're saved", "Onde são salvos"), false, |ui| {
                    if path_field(ui, &path, tr!("Cambiar", "Change", "Alterar")) {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_title(tr!("Carpeta para los clips", "Folder for clips", "Pasta para os clipes"))
                            .set_directory(&self.cfg.output_dir)
                            .pick_folder()
                        {
                            self.cfg.output_dir = p;
                        }
                    }
                });
            });
        });
    }

    pub(super) fn global_keys_section(&mut self, ui: &mut egui::Ui) {
        flat(ui, |ui| {
            for a in GlobalAction::ALL {
                // Guardar clip siempre tiene tecla; los demás se pueden quitar.
                let optional = a != GlobalAction::SaveClip;
                if optional {
                    divider(ui);
                }
                row(ui, a.label(), LABEL_W + 40.0, |ui| {
                    let (vk, mods) = self.cfg.hotkey(a);
                    let capturing = self.capturing == Some(a);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if optional && vk != 0 && !capturing && button(ui, tr!("Quitar", "Remove", "Remover"), Kind::Ghost).clicked() {
                            let (v, m) = self.cfg.hotkey_mut(a);
                            *v = 0;
                            *m = 0;
                        }
                        let text = if capturing {
                            tr!("Apretá una tecla…", "Press a key…", "Aperte uma tecla…").to_string()
                        } else if vk == 0 {
                            tr!("Sin asignar", "Not set", "Não definido").to_string()
                        } else {
                            hotkey_name(vk, mods)
                        };
                        let kind = if capturing { Kind::Selected } else { Kind::Secondary };
                        let w = ui.available_width();
                        if button_sized(ui, &text, kind, egui::vec2(w, 34.0)).clicked() {
                            self.start_capture(a);
                        }
                    });
                });
            }
            let note = if self.capturing.is_some() {
                capture_hint().to_string()
            } else if let Some(n) = &self.global_note {
                n.clone()
            } else {
                tr!(
                    "Los atajos del editor se cambian desde el editor, en «Ajustes del editor» (la tuerca).",
                    "Editor shortcuts are changed from the editor, in “Editor settings” (the gear).",
                    "Os atalhos do editor são alterados no próprio editor, em “Configurações do editor” (a engrenagem)."
                )
                .to_string()
            };
            ui.label(RichText::new(note).size(12.5).color(MUTED));
        });
    }

    /// Audio: salida, volúmenes y micrófono. El "Juego" aparte solo existe con la salida predeterminada.
    fn audio_section(&mut self, ui: &mut egui::Ui) {
        section(ui, tr!("Audio", "Audio", "Áudio"), |ui| {
            setting_list(ui, |ui| {
                let separate = self.cfg.output_device.is_empty();
                let missing = !separate && !self.outputs.iter().any(|(id, _)| *id == self.cfg.output_device);
                let (desc, warn) = if missing {
                    (tr!("Salida desconectada: reconectala o elegí otra", "Output disconnected: reconnect it or pick another", "Saída desconectada: reconecte ou escolha outra"), true)
                } else {
                    (tr!("Juego, Discord, música y navegador", "Game, Discord, music and browser", "Jogo, Discord, música e navegador"), false)
                };
                let full = if separate {
                    tr!(
                        "Con «Predeterminado», el juego y todo lo demás (Discord, música, navegador) se graban por separado, cada uno con su volumen.",
                        "With “Default”, the game and everything else (Discord, music, browser) are recorded separately, each with its own volume.",
                        "Com “Padrão”, o jogo e todo o resto (Discord, música, navegador) são gravados separados, cada um com seu volume."
                    )
                } else {
                    tr!(
                        "El juego ya va incluido en la salida elegida; no se mezcla dos veces.",
                        "The game is already included in the selected output; it isn't mixed twice.",
                        "O jogo já está incluído na saída escolhida; ele não é mixado duas vezes."
                    )
                };
                setting_row(ui, tr!("Salida de audio", "Audio output", "Saída de áudio"), desc, full, warn, |ui| {
                    let default = tr!("Predeterminado", "Default", "Padrão");
                    let current = self.output_name();
                    egui::ComboBox::from_id_salt("output_device")
                        .width((ui.available_width() - 48.0).max(60.0))
                        .truncate()
                        .selected_text(current.clone())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.cfg.output_device, String::new(), default);
                            for (id, name) in &self.outputs {
                                ui.selectable_value(&mut self.cfg.output_device, id.clone(), name);
                            }
                        })
                        .response
                        .on_hover_text(current);
                    let tip = tr!("Buscar salidas conectadas", "Look for connected outputs", "Procurar saídas conectadas");
                    if icon_only_button(ui, Glyph::Rotate, Kind::Secondary, tip).clicked() {
                        self.outputs = audio::output_devices();
                    }
                });
                if separate {
                    let (desc, full) = if self.cfg.game_audio {
                        (
                            tr!("Se detecta solo el juego en pantalla completa", "The fullscreen game is detected automatically", "O jogo em tela cheia é detectado sozinho"),
                            tr!(
                                "Se detecta solo: el juego que tengas en pantalla completa. Mientras no haya uno, todo va a Escritorio.",
                                "Detected automatically: whatever game you have in fullscreen. While there isn't one, everything goes to Desktop.",
                                "Detectado sozinho: o jogo que estiver em tela cheia. Enquanto não houver um, tudo vai para Área de trabalho."
                            ),
                        )
                    } else {
                        let off = tr!(
                            "Silenciado: el juego no se va a escuchar en los clips.",
                            "Muted: the game won't be heard in clips.",
                            "Silenciado: o jogo não vai ser ouvido nos clipes."
                        );
                        (off, off)
                    };
                    setting_row(ui, tr!("Juego", "Game", "Jogo"), desc, full, false, |ui| {
                        volume_control(ui, &mut self.cfg.game_audio, &mut self.cfg.game_volume, 100);
                    });
                }
                let (name, desc, full) = if separate {
                    let all = tr!("Todo lo demás: Discord, música, navegador.", "Everything else: Discord, music, browser.", "Todo o resto: Discord, música, navegador.");
                    (tr!("Escritorio", "Desktop", "Área de trabalho"), all, all)
                } else {
                    (
                        tr!("Volumen de la salida", "Output volume", "Volume da saída"),
                        tr!("Si se desconecta, no se graba otra", "If it disconnects, no other is recorded", "Se desconectar, nenhuma outra é gravada"),
                        tr!(
                            "Todo lo que suena por esa salida. Si se desconecta, no se graba otra; reconectala o elegí una distinta.",
                            "Everything playing through that output. If disconnected, no other output is recorded; reconnect it or choose another.",
                            "Tudo que toca nessa saída. Se ela desconectar, nenhuma outra será gravada; reconecte ou escolha outra."
                        ),
                    )
                };
                setting_row(ui, name, desc, full, false, |ui| {
                    volume_control(ui, &mut self.cfg.desktop_audio, &mut self.cfg.desktop_volume, 100);
                });
                let full = if self.cfg.mic_audio {
                    tr!(
                        "Tu voz se mezcla en el clip. También lo podés prender o apagar desde el ícono de la bandeja.",
                        "Your voice is mixed into the clip. You can also turn it on or off from the tray icon.",
                        "Sua voz é mixada no clipe. Você também pode ligá-lo ou desligá-lo pelo ícone da bandeja."
                    )
                } else {
                    tr!("Apagado: tu voz no queda en los clips.", "Off: your voice isn't in clips.", "Desligado: sua voz não fica nos clipes.")
                };
                setting_row(
                    ui,
                    tr!("Micrófono", "Microphone", "Microfone"),
                    tr!("También desde el ícono de la bandeja", "Also from the tray icon", "Também pelo ícone da bandeja"),
                    full,
                    false,
                    |ui| volume_control(ui, &mut self.cfg.mic_audio, &mut self.cfg.mic_volume, 200),
                );
                if self.cfg.mic_audio {
                    let missing = !self.cfg.mic_device.is_empty() && !self.mics.iter().any(|(id, _)| *id == self.cfg.mic_device);
                    let (desc, warn) = if missing {
                        (tr!("Micrófono desconectado: reconectalo o elegí otro", "Microphone disconnected: reconnect it or pick another", "Microfone desconectado: reconecte ou escolha outro"), true)
                    } else {
                        (tr!("Cuál micrófono se graba", "Which microphone is recorded", "Qual microfone é gravado"), false)
                    };
                    setting_row(ui, tr!("Dispositivo del micrófono", "Microphone device", "Dispositivo do microfone"), desc, desc, warn, |ui| {
                        let default = tr!("Predeterminado de Windows", "Windows default", "Padrão do Windows");
                        let current = if self.cfg.mic_device.is_empty() {
                            default.to_string()
                        } else {
                            self.mics
                                .iter()
                                .find(|(id, _)| *id == self.cfg.mic_device)
                                .map(|(_, n)| n.clone())
                                .unwrap_or_else(|| tr!("Micrófono desconectado", "Microphone disconnected", "Microfone desconectado").into())
                        };
                        egui::ComboBox::from_id_salt("mic")
                            .width((ui.available_width() - 48.0).max(60.0))
                            .truncate()
                            .selected_text(current.clone())
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.cfg.mic_device, String::new(), default);
                                for (id, name) in self.mics.clone() {
                                    ui.selectable_value(&mut self.cfg.mic_device, id, name);
                                }
                            })
                            .response
                            .on_hover_text(current);
                        let tip = tr!("Buscar micrófonos conectados", "Look for connected microphones", "Procurar microfones conectados");
                        if icon_only_button(ui, Glyph::Rotate, Kind::Secondary, tip).clicked() {
                            self.mics = audio::capture_devices();
                        }
                    });
                }
            });
        });
    }

    pub(super) fn general_section(&mut self, ui: &mut egui::Ui) {
        section(ui, tr!("Preferencias", "Preferences", "Preferências"), |ui| {
            row(ui, tr!("Idioma", "Language", "Idioma"), LABEL_W, |ui| {
                let mut opts = vec![(Language::Auto, tr!("Automático", "Automatic", "Automático"))];
                opts.extend(Lang::ALL.map(|l| (Language::from(l), l.name())));
                seg(ui, &mut self.cfg.language, &opts);
            });
            let system = Language::Auto.resolve().name();
            hint(
                ui,
                LABEL_W + 8.0,
                trf!(
                    "Automático usa el idioma de Windows ({system}).",
                    "Automatic follows the Windows language ({system}).",
                    "Automático segue o idioma do Windows ({system})."
                ),
            );
            divider(ui);
            row(ui, tr!("Sonido al guardar", "Sound on save", "Som ao salvar"), LABEL_W, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    toggle(ui, &mut self.cfg.sound_on_save);
                    if button(ui, tr!("Probar sonido", "Test sound", "Testar som"), Kind::Secondary).clicked() {
                        sound::play_saved();
                    }
                });
            });
            divider(ui);
            row(ui, tr!("Iniciar con Windows", "Start with Windows", "Iniciar com o Windows"), LABEL_W, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut a = self.autostart;
                    if toggle(ui, &mut a).changed() {
                        autostart::set(a);
                        self.autostart = autostart::enabled();
                    }
                });
            });
        });
    }
}

fn ago(t: SystemTime) -> String {
    let s = SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    // La unidad en singular y plural.
    let hace = |n: u64, [one, many]: [&str; 2]| {
        let unit = if n == 1 { one } else { many };
        trf!("hace {n} {unit}", "{n} {unit} ago", "há {n} {unit}")
    };
    match s {
        0..=59 => tr!("hace un momento", "a moment ago", "agora há pouco").into(),
        60..=3599 => hace(s / 60, ["min", "min"]),
        3600..=86_399 => hace(s / 3600, ["h", "h"]),
        86_400..=172_799 => tr!("ayer", "yesterday", "ontem").into(),
        172_800..=604_799 => hace(s / 86_400, tr!(["día", "días"], ["day", "days"], ["dia", "dias"])),
        604_800..=2_591_999 => hace(s / 604_800, tr!(["semana", "semanas"], ["week", "weeks"], ["semana", "semanas"])),
        2_592_000..=31_535_999 => hace(s / 2_592_000, tr!(["mes", "meses"], ["month", "months"], ["mês", "meses"])),
        _ => hace(s / 31_536_000, tr!(["año", "años"], ["year", "years"], ["ano", "anos"])),
    }
}

/// Interruptor + control de volumen con su porcentaje, para una fila de audio.
fn volume_control(ui: &mut egui::Ui, on: &mut bool, vol: &mut u32, max: u32) {
    toggle(ui, on).on_hover_text(if *on { tr!("Silenciar", "Mute", "Silenciar") } else { tr!("Activar", "Unmute", "Ativar") });
    ui.add_space(8.0);
    ui.add_enabled_ui(*on, |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 86.0).max(60.0);
        ui.add(egui::Slider::new(vol, 0..=max).suffix(" %"));
    });
}
