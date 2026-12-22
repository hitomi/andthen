//! Acquire a checked directory before admission. Each file is a separate
//! effect with its own permit, including in a mixed text/image/video batch.
use super::*;
use crate::commands::Exporter;
use std::{io::Cursor, path::Path};

pub struct ExportFolder(Exporter);

impl ExportFolder {
    pub fn open(path: &Path, english: bool) -> Result<Self, Error> {
        Exporter::new(path, english, None)
            .map(Self)
            .map_err(|_| Error::Denied)
    }

    fn write(&mut self, reader: &Reader, item: &Selected) -> Result<Outcome, Error> {
        use Representation::*;
        let writer = &mut self.0;
        Ok(match item.representation() {
            PlainText | OcrText | FilePaths => writer.write_result(
                "AndThen",
                "txt",
                item.text().ok_or(Error::Missing)?.as_bytes(),
            ),
            RichText => {
                let material =
                    plist::Value::from_reader(Cursor::new(item.rich().ok_or(Error::Invalid)?))
                        .ok()
                        .and_then(plist::Value::into_dictionary)
                        .ok_or(Error::Invalid)?;
                let (extension, bytes) = [("public.rtf", "rtf"), ("public.html", "html")]
                    .into_iter()
                    .find_map(|(name, ext)| Some((ext, material.get(name)?.as_data()?)))
                    .ok_or(Error::Invalid)?;
                writer.write_result("AndThen", extension, bytes)
            }
            RenderedImage => {
                let frame = reader.frozen_render(&item.clone().into())?;
                media::checked_seal(&frame.pixels, frame.markup.as_deref())?;
                let image = crate::local::decode(&frame.pixels).map_err(|_| Error::Invalid)?;
                let mut png = Cursor::new(Vec::new());
                image
                    .write_to(&mut png, image::ImageFormat::Png)
                    .map_err(|_| Error::Invalid)?;
                writer.write_result("AndThen", "png", png.get_ref().as_slice())
            }
            Video => {
                let [file] = item.files().ok_or(Error::Missing)? else {
                    return Err(Error::Invalid);
                };
                let ext = file
                    .path
                    .extension()
                    .and_then(|e| e.to_str())
                    .ok_or(Error::Invalid)?;
                let source =
                    andthen_storage::content::open_reviewed(file).map_err(|_| Error::Stale)?;
                let result = writer.write_result("AndThen", ext, source);
                let mut after = file.clone();
                andthen_storage::content::recheck_file(&mut after);
                if after.availability != Availability::Ready && result != Outcome::Failed {
                    Outcome::Unknown
                } else {
                    result
                }
            }
            _ => return Err(Error::Denied),
        })
    }
}

impl Tasks {
    pub(crate) fn export_batch(
        self: &Rc<Self>,
        batch: Batch,
        mut folder: ExportFolder,
    ) -> Result<(), Error> {
        let reader = self.reader()?;
        let owner = self.clone();
        let rt = jobs::runtime().ok_or(Error::Retired)?;
        jobs::task(async move {
            let _ = rt
                .spawn_blocking(move || {
                    for index in 0..batch.len() {
                        let Ok(transfer) = batch.prepare(index) else {
                            continue;
                        };
                        if let Ok(((), report)) = transfer.dispatch(|_, item| {
                            ((), folder.write(&reader, item).unwrap_or(Outcome::Failed))
                        }) {
                            let _ = report.settle();
                        }
                    }
                })
                .await;
            owner.drain();
            owner.refresh();
            Ok(())
        })
        .then_some(())
        .ok_or(Error::Retired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Application;
    use andthen_storage::live::Live;
    use std::fs;

    #[test]
    fn generated_qr_is_selectable_and_exports_alongside_its_input() {
        let root = std::env::temp_dir().join(format!("andthen-result-{}", Uuid::new_v4()));
        let app = Application::new(Live::open(&root, false, 1 << 27).unwrap());
        let out = root.join("output");
        fs::create_dir(&out).unwrap();
        let queue = jobs::bind();
        let tasks = &app.tasks;
        tasks.connect(Devices {
            video: None,
            clipboard_layout: crate::input::output::Layout::Mac,
            codes: None,
            recognize: |_, _, _| unreachable!(),
            copy_intent: || unreachable!(),
            write: |_, _, _| unreachable!(),
        });
        let text = tasks.temporary("问答", Origin::Selection);
        let qr = tasks
            .menu(&text)
            .into_iter()
            .find(|a| a.offer.id == OperationId::Builtin(Builtin::GenerateQr))
            .unwrap();
        let result = tasks
            .invoke(
                Uuid::new_v4(),
                &qr,
                HashMap::from([("size".into(), "256".into())]),
            )
            .unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let snapshot = result.snapshot().unwrap();
        assert_eq!(snapshot.persistence, Persistence::Temporary);
        let image = snapshot.ready.unwrap().select(&[0]).unwrap();
        let group = Selection::new(vec![
            text.single().unwrap().clone(),
            image.single().unwrap().clone(),
        ])
        .unwrap();
        drop(result);
        let export = tasks
            .menu(&group)
            .into_iter()
            .find(Choice::needs_folder)
            .unwrap();
        assert!(matches!(
            tasks.invoke(Uuid::new_v4(), &export, HashMap::new()),
            Err(Error::Denied)
        ));
        let receipt = tasks
            .invoke_at(
                Uuid::new_v4(),
                &export,
                HashMap::new(),
                Some(ExportFolder::open(&out, true).unwrap()),
            )
            .unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let done = receipt.snapshot().unwrap();
        assert!(matches!(done.state, State::Delivered));
        assert!(done.ready.is_none());
        assert_eq!(done.deliveries.len(), 2);
        for (index, record) in done.deliveries.iter().enumerate() {
            assert_eq!(record.index, index as u32);
            assert_eq!(record.outcome, Outcome::Confirmed);
        }
        assert_eq!(fs::read_to_string(out.join("AndThen.txt")).unwrap(), "问答");
        assert_eq!(
            image::image_dimensions(out.join("AndThen.png")).unwrap(),
            (256, 256)
        );
        #[cfg(unix)]
        {
            // The chosen directory is swapped before the writer takes ownership.
            // Reconfirm only the second position. The first stays pending.
            let folder = ExportFolder::open(&out, true).unwrap();
            fs::rename(&out, root.join("moved")).unwrap();
            fs::create_dir(&out).unwrap();
            let failed = tasks
                .invoke_at(Uuid::new_v4(), &export, HashMap::new(), Some(folder))
                .unwrap();
            jobs::drive(queue.try_recv().unwrap()).unwrap();
            let records = failed.snapshot().unwrap().deliveries;
            assert_eq!(records.len(), 2);
            assert!(records.iter().all(|r| r.outcome == Outcome::Failed));
            let mut pending = tasks.pending();
            pending.sort_by_key(|item| item.delivery(tasks).unwrap().0.index);
            let [text, png] = pending[..] else {
                panic!("expected two retryable exports")
            };
            assert!(png.can_retry() && png.needs_folder());
            let destination = || Some(ExportFolder::open(&out, true).unwrap());
            assert!(tasks.resume_at(png, destination()).unwrap().is_none());
            assert!(matches!(
                tasks.resume_at(png, destination()),
                Err(Error::Stale)
            ));
            jobs::drive(queue.try_recv().unwrap()).unwrap();
            assert_eq!(tasks.pending(), [text]);
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
            assert!(out.join("AndThen.png").is_file());
            tasks.abandon(text).unwrap();
        }
        jobs::shutdown();
        drop(receipt);
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}
