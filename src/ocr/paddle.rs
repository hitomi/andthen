mod models;

use super::{Line, Span};
use anyhow::{Context, Result};
use image::{RgbaImage, buffer::ConvertBuffer};
use once_cell::sync::OnceCell;
use parking_lot::Mutex;
use qppocr_core::pipeline::{Dictionary, Engine, PipelineConfig, image::Image};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaddleModel {
    Tiny,
    Small,
    Medium,
}

type EngineSlot = Arc<OnceCell<Engine>>;

impl PaddleModel {
    // Share initialization for the current model without blocking other tiers on its download.
    fn engine_slot(self) -> EngineSlot {
        static CACHE: Mutex<Option<(PaddleModel, EngineSlot)>> = Mutex::new(None);
        let mut cache = CACHE.lock();
        match &*cache {
            Some((model, slot)) if *model == self => slot.clone(),
            _ => cache.insert((self, EngineSlot::default())).1.clone(),
        }
    }

    fn load_engine(self) -> Result<Engine> {
        let weights = self.weights(|_| true)?;
        let config = PipelineConfig {
            // Share one worker pool across tiers instead of creating one per shard.
            rec_shards: 0,
            threads: 4,
            ..Default::default()
        };
        Engine::open_bytes(
            &weights.det,
            &weights.rec,
            None,
            "PP-OCRv6",
            Dictionary::Text(weights.dict.to_owned()),
            config,
        )
        .context("Could not initialize PaddleOCR")
    }

    pub(super) fn recognize(self, image: &RgbaImage) -> Result<Vec<Line>> {
        let slot = self.engine_slot();
        let engine = slot.get_or_try_init(|| self.load_engine())?;
        let rgb: image::RgbImage = image.convert();
        let (w, h) = (rgb.width().try_into()?, rgb.height().try_into()?);
        let input = Image {
            w,
            h,
            c: 3,
            orig_w: w,
            orig_h: h,
            data: rgb.into_raw(),
        };
        let output = engine.run(&input).context("PaddleOCR recognition failed")?;
        Ok(output
            .lines
            .into_iter()
            .map(|line| Line {
                text: line.text,
                corners: line.pts,
                confidence: Some(line.confidence),
                spans: line
                    .chars
                    .into_iter()
                    .map(|ch| Span {
                        text: ch.text,
                        corners: ch.pts,
                    })
                    .collect(),
            })
            .collect())
    }
}
