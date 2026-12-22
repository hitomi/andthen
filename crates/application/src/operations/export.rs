//! Batch sheets keep position identity, even when two positions refer to
//! the same revision. Preflight never consumes a delivery permission.
use super::*;

const EXPORT: OperationId = OperationId::Builtin(Builtin::Export);
const ASK: OperationId = OperationId::Native("askImages");

fn capabilities() -> Capabilities {
    // The draft is not a send. Model limits and credential availability
    // belong to the model explicitly chosen in the chat composer.
    Capabilities {
        library: true,
        export_target: true,
        ai: true,
        max_images: Some(usize::MAX),
        ..Default::default()
    }
}

impl Tasks {
    /// The whole selection must still belong to the workspace. Only a
    /// representation mismatch can be treated as an inapplicable position.
    pub(crate) fn image_preflight(
        &self,
        selection: &Selection,
        chat: bool,
    ) -> Result<(Vec<bool>, Option<Selection>), Error> {
        let caps = capabilities();
        let id = if chat { ASK } else { EXPORT };
        let offers = self.preflight_each(id, selection, &caps)?;
        let applicable = offers
            .into_iter()
            .zip(selection.items())
            .map(|(offer, item)| match offer.status {
                Status::Ready if item.representation() != Representation::RenderedImage => {
                    Ok(false)
                }
                Status::Ready => Ok(true),
                Status::Forbidden(Reason::Representation) => Ok(false),
                other => Err(Error::Rejected(other)),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let draft = if chat && applicable.iter().all(|&yes| yes) {
            let choice = self
                .available(selection, &caps)
                .into_iter()
                .find(|c| c.offer.id == id)
                .ok_or(Error::Missing)?;
            let binding = self.bind_choice(&choice, selection, &HashMap::new(), &caps)?;
            Some(binding.selection().clone())
        } else {
            None
        };
        Ok((applicable, draft))
    }

    pub(crate) fn export_item(
        &self,
        intent: Uuid,
        position: usize,
        item: &Selected,
        retry: bool,
    ) -> Result<Batch, Error> {
        let caps = capabilities();
        if item.representation() != Representation::RenderedImage {
            return Err(Error::Denied);
        }
        let index = u32::try_from(position).map_err(|_| Error::Invalid)?;
        if retry {
            let pending = self
                .pending()
                .into_iter()
                .find(|p| {
                    p.kind() == PendingKind::Delivery(Delivery::Export)
                        && p.delivery(self)
                            .is_ok_and(|(key, _)| key.intent == intent && key.index == index)
                })
                .ok_or(Error::Stale)?;
            return self.retry_delivery(pending, &caps);
        }
        let input = Selection::from(item.clone());
        let choice = self
            .available(&input, &caps)
            .into_iter()
            .find(|c| c.offer.id == EXPORT)
            .ok_or(Error::Missing)?;
        let Submission::Delivery(batch) =
            self.admit_position(intent, &choice, input, index, HashMap::new(), &caps)?
        else {
            return Err(Error::Denied);
        };
        Ok(batch)
    }
}
