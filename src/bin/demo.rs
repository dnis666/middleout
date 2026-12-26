use eframe::egui::{self, Color32, RichText};
use middleout::{inspect, pack, play, unpack, Pcm, Sizes};
use rfd::FileDialog;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

struct Selection {
    path: PathBuf,
    bytes: u64,
    archive: Option<(Sizes, Option<Pcm>)>,
}

enum Done {
    Selected(Selection, Option<String>),
    Restored(PathBuf),
    Played,
}

fn open(path: PathBuf) -> io::Result<Done> {
    let mut file = File::open(&path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("Choose a regular file"));
    }
    let mut magic = [0; 4];
    if metadata.len() >= 4 {
        file.read_exact(&mut magic)?;
    }
    let (archive, warning) = if &magic == b"MOUT" {
        match inspect(&path) {
            Ok(info) => (Some(info), None),
            Err(error) => (
                None,
                Some(format!(
                    "Cannot open as an archive ({error}). You can still pack these bytes."
                )),
            ),
        }
    } else {
        (None, None)
    };
    Ok(Done::Selected(
        Selection {
            path,
            bytes: metadata.len(),
            archive,
        },
        warning,
    ))
}

#[derive(Default)]
struct Demo {
    selected: Option<Selection>,
    worker: Option<JoinHandle<io::Result<Done>>>,
    stop: Option<Arc<AtomicBool>>,
    status: String,
    error: Option<String>,
}

impl Demo {
    fn launch(&mut self, message: &str, job: impl FnOnce() -> io::Result<Done> + Send + 'static) {
        self.status = message.into();
        self.error = None;
        self.worker = Some(std::thread::spawn(job));
    }

    fn finish(&mut self, result: io::Result<Done>) {
        self.stop = None;
        self.status.clear();
        match result {
            Ok(Done::Selected(file, warning)) => {
                self.selected = Some(file);
                self.error = warning;
            }
            Ok(Done::Restored(path)) => {
                self.status = format!("Verified and restored to {}", path.display())
            }
            Ok(Done::Played) => {}
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn choose(&mut self, path: PathBuf) {
        self.selected = None;
        self.launch("Opening file…", move || open(path));
    }

    fn save(&mut self, restore: bool) {
        let source = self.selected.as_ref().unwrap().path.clone();
        let name = source.file_name().unwrap().to_string_lossy();
        let proposed = if restore {
            format!("restored-{}", name.strip_suffix(".mo").unwrap_or(&name))
        } else {
            format!("{name}.mo")
        };
        let mut dialog = FileDialog::new().set_file_name(proposed);
        if let Some(parent) = source.parent() {
            dialog = dialog.set_directory(parent);
        }
        if let Some(path) = dialog.save_file() {
            if restore {
                self.launch("Decoding and checking bytes…", move || {
                    unpack(&source, &path)?;
                    Ok(Done::Restored(path))
                });
            } else {
                self.launch("Packing file…", move || {
                    pack(&source, &path, false)?;
                    open(path)
                });
            }
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui) {
        let busy = self.worker.is_some();
        ui.horizontal(|ui| {
            ui.label(RichText::new("MiddleOut").size(26.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Choose file…"))
                    .clicked()
                {
                    if let Some(path) = FileDialog::new().pick_file() {
                        self.choose(path);
                    }
                }
            });
        });
        ui.add_space(17.0);
        let hovered = ui.input(|i| !i.raw.hovered_files.is_empty());
        let accent = Color32::from_rgb(81, 221, 185);
        let stroke = if hovered {
            accent
        } else {
            Color32::from_gray(76)
        };
        egui::Frame::new()
            .fill(Color32::from_rgb(34, 38, 45))
            .stroke((1.0, stroke))
            .corner_radius(10)
            .inner_margin(if self.selected.is_none() { 72 } else { 20 })
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    if let Some(file) = &self.selected {
                        let name = file.path.file_name().unwrap().to_string_lossy();
                        ui.label(RichText::new(name).size(19.0).strong())
                            .on_hover_text(file.path.display().to_string());
                        if let Some((_, Some(pcm))) = file.archive {
                            let layout = if pcm.channels == 1 { "Mono" } else { "Stereo" };
                            ui.label(format!(
                                "PCM   /   {} Hz   /   {} bit   /   {layout}",
                                pcm.rate, pcm.bits
                            ));
                        } else {
                            ui.label(if file.archive.is_some() {
                                "MiddleOut archive"
                            } else {
                                "Ready to pack"
                            });
                        }
                    } else {
                        ui.label(RichText::new("Drop a file here").size(19.0).color(accent));
                        ui.label("Pack any file or open a .mo archive");
                    }
                });
            });
        ui.add_space(16.0);
        if let Some(file) = &self.selected {
            let archive = file.archive;
            let original = archive.map_or(file.bytes, |(size, _)| size.original);
            ui.columns(3, |columns| {
                let metric = |ui: &mut egui::Ui, label: &str, value: String| {
                    ui.label(RichText::new(label).color(Color32::from_gray(182)));
                    ui.label(RichText::new(value).size(19.0).monospace().strong());
                };
                metric(&mut columns[0], "Original bytes", original.to_string());
                metric(
                    &mut columns[1],
                    "Archive bytes",
                    archive.map_or("—".into(), |(s, _)| s.archive.to_string()),
                );
                metric(
                    &mut columns[2],
                    "Change",
                    archive.map_or("—".into(), |(s, _)| s.change()),
                );
            });
            ui.add_space(18.0);
            ui.horizontal_wrapped(|ui| {
                let label = if archive.is_some() {
                    "Restore as…"
                } else {
                    "Pack as…"
                };
                let button =
                    egui::Button::new(RichText::new(label).color(Color32::BLACK)).fill(accent);
                if ui.add_enabled(!busy, button).clicked() {
                    self.save(archive.is_some());
                }
                if let Some((_, Some(_))) = archive {
                    if ui.add_enabled(!busy, egui::Button::new("Play")).clicked() {
                        let path = self.selected.as_ref().unwrap().path.clone();
                        let stop = Arc::new(AtomicBool::new(false));
                        self.stop = Some(stop.clone());
                        self.launch("Playing from archive…", move || {
                            play(&path, &stop)?;
                            Ok(Done::Played)
                        });
                    }
                    if ui
                        .add_enabled(self.stop.is_some(), egui::Button::new("Stop"))
                        .clicked()
                    {
                        self.stop.as_ref().unwrap().store(true, Ordering::Relaxed);
                    }
                }
            });
            ui.add_space(16.0);
        }
        if let Some(message) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, message);
        } else if self.status.is_empty() {
            let message = if self
                .selected
                .as_ref()
                .is_some_and(|file| file.archive.is_some())
            {
                "Restore verifies the archive before saving. Choose a new output name."
            } else {
                "Files stay on this computer. Existing files are never replaced."
            };
            ui.label(RichText::new(message).color(Color32::from_gray(178)));
        } else {
            ui.horizontal_wrapped(|ui| {
                if busy {
                    ui.spinner();
                }
                ui.label(&self.status);
            });
        }
    }
}

impl eframe::App for Demo {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some(worker) = &self.worker {
            if worker.is_finished() {
                let result = self
                    .worker
                    .take()
                    .unwrap()
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("Worker stopped unexpectedly")));
                self.finish(result);
            }
        } else if let Some(path) = ctx.input(|i| i.raw.dropped_files.first()?.path.clone()) {
            self.choose(path);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(22, 25, 31))
                    .inner_margin(24),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().button_padding = egui::vec2(16.0, 9.0);
                egui::ScrollArea::vertical().show(ui, |ui| self.panel(ui));
            });
        if self.worker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([590., 355.])
            .with_min_inner_size([480., 315.]),
        ..Default::default()
    };
    eframe::run_native(
        "MiddleOut",
        options,
        Box::new(|cc| {
            let mut visuals = egui::Visuals::dark();
            visuals.override_text_color = Some(Color32::from_gray(230));
            visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(61, 67, 79);
            cc.egui_ctx.set_visuals(visuals);
            let mut app = Demo::default();
            if let Some(path) = std::env::args_os().nth(1) {
                app.choose(path.into());
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopening_and_playback_failure_keep_restore_available() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("take");
        let archive = dir.path().join("no-extension");
        let dest = dir.path().join("restored");
        let wav = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x02\0\0\0\xff\x7f";
        std::fs::write(&source, wav).unwrap();
        pack(&source, &archive, false).unwrap();
        std::fs::remove_file(&source).unwrap();
        let mut app = Demo::default();
        app.finish(open(archive));
        app.stop = Some(Arc::new(AtomicBool::new(false)));
        app.finish(Err(io::Error::other("test device error")));
        assert!(app.error.is_some());
        assert!(app.stop.is_none());
        let file = app.selected.unwrap();
        assert!(matches!(file.archive, Some((_, Some(_)))));
        unpack(&file.path, &dest).unwrap();
        assert_eq!(std::fs::read(dest).unwrap(), wav);
    }
}
