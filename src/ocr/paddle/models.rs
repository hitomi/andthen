use super::PaddleModel;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    fs,
    io::{Read, Write},
    path::Path,
    time::Duration,
};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub(super) struct Weights {
    pub det: Cow<'static, [u8]>,
    pub rec: Cow<'static, [u8]>,
    pub dict: &'static str,
}

struct ModelFile {
    url: &'static str,
    size: usize,
    sha256: &'static str,
}

// Pinned PaddlePaddle exports. The two larger recognizers share a character table.
const SMALL: [ModelFile; 2] = [
    ModelFile {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/28fe5895c24fd108c19eb3e8479f4ab385fbfc62/inference.onnx",
        size: 9_880_512,
        sha256: "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e",
    },
    ModelFile {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/b8f84f0b80c529de40b4fbb3544b84fa7233a513/inference.onnx",
        size: 21_159_378,
        sha256: "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
    },
];
const MEDIUM: [ModelFile; 2] = [
    ModelFile {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx/resolve/61323801669c338b7891481ec7bac61ce31b576a/inference.onnx",
        size: 62_032_837,
        sha256: "eb13b44b25bb36f89528b68720af8a61d9cf381176107f465db1757b65d086e1",
    },
    ModelFile {
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/resolve/50c7eacafc52fa7bcf4194e8cd08e46f8558504b/inference.onnx",
        size: 76_554_979,
        sha256: "9c09abf0957f7968c7586464b7397b84ad2387a0497a351af40e9acc71b673ba",
    },
];

impl PaddleModel {
    /// Populate the on-disk cache without starting inference. Run on a worker.
    /// Return false from the percentage callback to cancel the download.
    pub fn prepare(self, progress: impl FnMut(u8) -> bool) -> Result<()> {
        self.weights(progress)?;
        Ok(())
    }

    pub(super) fn weights(self, mut progress: impl FnMut(u8) -> bool) -> Result<Weights> {
        let [det, rec] = match self {
            Self::Tiny => {
                return Ok(Weights {
                    det: Cow::Borrowed(include_bytes!("../../../assets/ocr/det.onnx")),
                    rec: Cow::Borrowed(include_bytes!("../../../assets/ocr/rec.onnx")),
                    dict: include_str!("../../../assets/ocr/dict.txt"),
                });
            }
            Self::Small => SMALL,
            Self::Medium => MEDIUM,
        };
        let dir = dirs::cache_dir()
            .map(crate::app_dir)
            .context("Missing cache directory")?
            .join("ocr");
        fs::create_dir_all(&dir)?;
        let total = det.size + rec.size;
        let mut done = 0;
        let mut report = |bytes| {
            let previous = done * 100 / total;
            done += bytes;
            let percent = done * 100 / total;
            ensure!(
                previous == percent || progress(percent as u8),
                "OCR download canceled"
            );
            Ok(())
        };
        Ok(Weights {
            det: det.load(&dir, &mut report)?.into(),
            rec: rec.load(&dir, &mut report)?.into(),
            dict: include_str!("../../../assets/ocr/dict-multilingual.txt"),
        })
    }
}

impl ModelFile {
    fn load(&self, dir: &Path, mut report: impl FnMut(usize) -> Result<()>) -> Result<Vec<u8>> {
        let path = dir.join(format!("{}.onnx", self.sha256));
        let valid = |bytes: &[u8]| hex::encode(Sha256::digest(bytes)) == self.sha256;
        if fs::metadata(&path).is_ok_and(|m| m.len() == self.size as u64) {
            let data = fs::read(&path)?;
            if valid(&data) {
                report(data.len())?;
                return Ok(data);
            }
        }

        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_per_read(Some(Duration::from_secs(30)))
            .timeout_global(Some(Duration::from_secs(600)))
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .new_agent();
        let mut response = agent.get(self.url).call()?;
        let mut reader = response.body_mut().as_reader();
        let mut data = vec![0; self.size];
        for chunk in data.chunks_mut(128 * 1024) {
            reader.read_exact(chunk)?;
            report(chunk.len())?;
        }
        ensure!(
            reader.read(&mut [0])? == 0 && valid(&data),
            "Invalid PaddleOCR model"
        );

        // Only publish complete, verified files, even if the app quits mid-download.
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&data)?;
        file.persist(path)?;
        Ok(data)
    }
}
