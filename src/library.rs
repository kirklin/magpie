//! The history as the window shows it, kept in step with the database.

use std::sync::Arc;

use anyhow::Result;
use gpui::{AppContext, Context, Task};

use crate::store::{App, Copied, Deleted, Entry, Store};

pub struct Library {
    pub store: Store,
    entries: Arc<Vec<Arc<Entry>>>,
}

impl Library {
    pub fn new(store: Store) -> Result<Self> {
        let entries = Arc::new(store.entries()?);
        Ok(Self { store, entries })
    }

    /// The pinned entries and then the most recent ones.
    pub fn entries(&self) -> &Arc<Vec<Arc<Entry>>> {
        &self.entries
    }

    /// Records something copied. Hashing files and decoding images happens in
    /// the background.
    pub fn insert(
        &mut self,
        copied: Copied,
        app: Option<App>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let store = self.store.clone();
        let entry = cx.background_spawn(async move {
            let id = store.insert(copied, app.as_ref())?;
            id.map(|id| store.entry(id)).transpose()
        });
        cx.spawn(async move |this, cx| {
            if let Some(entry) = entry.await? {
                this.update(cx, |this, cx| this.place(entry, cx))?;
            }
            Ok(())
        })
    }

    fn place(&mut self, entry: Arc<Entry>, cx: &mut Context<Self>) {
        let entries = Arc::make_mut(&mut self.entries);
        entries.retain(|other| other.id != entry.id);
        let place = (entry.pinned, entry.used);
        let index = entries.partition_point(|other| (other.pinned, other.used) > place);
        entries.insert(index, entry);
        cx.notify();
    }

    fn refresh(&mut self, id: i64, cx: &mut Context<Self>) -> Result<()> {
        let entry = self.store.entry(id)?;
        self.place(entry, cx);
        Ok(())
    }

    fn reload(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.entries = Arc::new(self.store.entries()?);
        cx.notify();
        Ok(())
    }

    pub fn touch(&mut self, id: i64, cx: &mut Context<Self>) -> Result<()> {
        self.store.touch(id)?;
        self.refresh(id, cx)
    }

    pub fn set_pinned(&mut self, id: i64, pinned: bool, cx: &mut Context<Self>) -> Result<()> {
        self.store.set_pinned(id, pinned)?;
        self.refresh(id, cx)
    }

    pub fn rename(&mut self, id: i64, name: &str, cx: &mut Context<Self>) -> Result<()> {
        self.store.rename(id, name)?;
        self.refresh(id, cx)
    }

    /// See [`Store::set_text`].
    pub fn set_text(&mut self, id: i64, text: &str, cx: &mut Context<Self>) -> Result<bool> {
        let changed = self.store.set_text(id, text)?;
        if changed {
            self.refresh(id, cx)?;
        }
        Ok(changed)
    }

    pub fn delete(&mut self, id: i64, cx: &mut Context<Self>) -> Result<Deleted> {
        let deleted = self.store.delete(id)?;
        Arc::make_mut(&mut self.entries).retain(|entry| entry.id != id);
        cx.notify();
        Ok(deleted)
    }

    pub fn restore(&mut self, deleted: &Deleted, cx: &mut Context<Self>) -> Result<()> {
        self.store.restore(deleted)?;
        // It may have replaced another entry.
        self.reload(cx)
    }

    /// Runs `change` on the database in the background and reads everything
    /// again if it says so.
    pub fn change<T: Send + 'static>(
        &mut self,
        change: impl FnOnce(&Store) -> Result<(T, bool)> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<Result<T>> {
        let store = self.store.clone();
        let changed = cx.background_spawn(async move { change(&store) });
        cx.spawn(async move |this, cx| {
            let result = changed.await;
            // Part of it may have happened before it failed.
            if result.as_ref().map_or(true, |(_, changed)| *changed) {
                this.update(cx, Self::reload)??;
            }
            Ok(result?.0)
        })
    }
}
