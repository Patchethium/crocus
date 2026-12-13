use crate::video::Video;
use eframe::egui::{self, ColorImage, TextureHandle};
use std::sync::mpsc::{self, Receiver, Sender};

const VIDEO_PATH: &str = "vendor/vids/ETS2-record.mp4";

enum Preview {
    Indexed(i64),
    Frame(i64, std::io::Result<ColorImage>),
    Failed(String),
}

pub(crate) struct CrocusApp {
    frame_idx: i64,
    frame_count: i64,
    canvas: Option<TextureHandle>,
    requests: Sender<i64>,
    previews: Receiver<Preview>,
    loading: bool,
    error: Option<String>,
}

impl CrocusApp {
    pub(crate) fn new(ctx: egui::Context) -> Self {
        let (requests, indices) = mpsc::channel();
        let (results, previews) = mpsc::channel();
        // Keep the decoder on its owning thread, including during initial indexing.
        std::thread::spawn(move || {
            let publish = |result| {
                let sent = results.send(result).is_ok();
                ctx.request_repaint();
                sent
            };
            let mut video = match Video::open(VIDEO_PATH) {
                Ok(video) if video.frame_count() > 0 => video,
                Ok(_) => {
                    publish(Preview::Failed("Video has no frames".into()));
                    return;
                }
                Err(err) => {
                    publish(Preview::Failed(format!("Cannot open {VIDEO_PATH}: {err}")));
                    return;
                }
            };
            let mut count = video.frame_count();
            publish(Preview::Indexed(count));
            for index in indices {
                let image = video
                    .seek(index)
                    .map(|frame| ColorImage::from_rgb([frame.width, frame.height], frame.rgb));
                // A fallback may discover a different decoded frame count.
                if video.frame_count() != count {
                    count = video.frame_count();
                    publish(Preview::Indexed(count));
                }
                if !publish(Preview::Frame(index, image)) {
                    break;
                }
            }
        });

        Self {
            frame_idx: 0,
            frame_count: 0,
            canvas: None,
            requests,
            previews,
            loading: false,
            error: None,
        }
    }

    fn request_frame(&mut self) {
        // Keep only one request in flight. When it completes, jump directly
        // to the latest slider position instead of replaying every drag event.
        if !self.loading {
            self.loading = self.requests.send(self.frame_idx).is_ok();
            self.error = (!self.loading).then(|| "Video worker stopped".into());
        }
    }

    fn receive_previews(&mut self, ctx: &egui::Context) {
        while let Ok(preview) = self.previews.try_recv() {
            match preview {
                Preview::Indexed(count) => {
                    self.frame_count = count;
                    if count > 0 {
                        self.frame_idx = self.frame_idx.min(count - 1);
                        self.request_frame();
                    }
                }
                Preview::Failed(message) => self.error = Some(message),
                Preview::Frame(index, result) => {
                    self.loading = false;
                    if index != self.frame_idx {
                        self.request_frame();
                        continue;
                    }
                    match result {
                        Ok(image) => match &mut self.canvas {
                            Some(texture) => texture.set(image, Default::default()),
                            None => {
                                self.canvas =
                                    Some(ctx.load_texture("video-frame", image, Default::default()))
                            }
                        },
                        Err(err) => self.error = Some(format!("Frame {index}: {err}")),
                    }
                }
            }
        }
    }
}

impl eframe::App for CrocusApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_previews(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.frame_count > 0 {
                ui.spacing_mut().slider_width = (ui.available_width() - 100.0).max(1.0);
                if ui
                    .add(
                        egui::Slider::new(&mut self.frame_idx, 0..=self.frame_count - 1)
                            .drag_value_speed(0.5)
                            .step_by(1.),
                    )
                    .changed()
                {
                    self.request_frame();
                }
            }
            if let Some(message) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, message);
            } else if self.frame_count == 0 {
                ui.label("Indexing video…");
            } else if let Some(canvas) = &self.canvas {
                ui.add(egui::Image::new(canvas).max_size(ui.available_size()));
            } else {
                ui.spinner();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubbing_skips_obsolete_frames() {
        let (requests, indices) = mpsc::channel();
        let (results, previews) = mpsc::channel();
        let mut app = CrocusApp {
            frame_idx: 0,
            frame_count: 0,
            canvas: None,
            requests,
            previews,
            loading: false,
            error: None,
        };
        let ctx = egui::Context::default();
        results.send(Preview::Indexed(100)).unwrap();
        app.receive_previews(&ctx);
        assert_eq!(indices.try_recv().unwrap(), 0);
        for index in [72, 19, 99] {
            app.frame_idx = index;
            app.request_frame();
        }
        assert!(indices.try_recv().is_err());
        let frame = |index| Preview::Frame(index, Ok(ColorImage::from_rgb([1, 1], &[0; 3])));
        results.send(frame(0)).unwrap();
        app.receive_previews(&ctx);
        assert!(app.canvas.is_none());
        assert_eq!(indices.try_recv().unwrap(), 99);
        results.send(frame(99)).unwrap();
        app.receive_previews(&ctx);
        assert!(app.canvas.is_some());
        assert!(!app.loading);
        app.request_frame();
        assert_eq!(indices.try_recv().unwrap(), 99);
        results.send(Preview::Indexed(98)).unwrap();
        results.send(frame(99)).unwrap();
        app.receive_previews(&ctx);
        assert_eq!(indices.try_recv().unwrap(), 97);
    }
}
