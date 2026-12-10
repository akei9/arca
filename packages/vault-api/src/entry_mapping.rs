use vault_core::entry::{self as core_entry, EntryPatch};
use vault_core::types::{EntryRevision, VaultEntry};

use crate::{CreateEntryRequest, EntryMutation, EntryView, RevisionView, SecretString};

pub(crate) fn entry_view(entry: &VaultEntry) -> EntryView {
    EntryView {
        id: entry.id.clone(),
        title: entry.title.clone(),
        username: entry.username.clone(),
        collection: entry.collection.clone(),
        url: entry.url.clone(),
        notes: entry.notes.clone(),
        tags: entry.tags.clone(),
        created_at: entry.created_at.clone(),
        updated_at: entry.updated_at.clone(),
        revision_count: entry.revisions.len(),
    }
}

pub(crate) fn revision_view(revision: &EntryRevision, password_changed: bool) -> RevisionView {
    RevisionView {
        captured_at: revision.captured_at.clone(),
        updated_at: revision.updated_at.clone(),
        title: revision.title.clone(),
        username: revision.username.clone(),
        collection: revision.collection.clone(),
        url: revision.url.clone(),
        notes: revision.notes.clone(),
        tags: revision.tags.clone(),
        password_changed,
    }
}

pub(crate) fn entry_patch(mutation: EntryMutation) -> EntryPatch {
    EntryPatch {
        title: mutation.title,
        username: mutation.username,
        password: mutation.password.map(SecretString::into_inner),
        collection: mutation.collection,
        url: mutation.url,
        notes: mutation.notes,
        tags: mutation.tags,
    }
}

pub(crate) fn entry_from_request(request: CreateEntryRequest) -> VaultEntry {
    let mut entry = core_entry::create_entry(
        &request.title,
        &request.username,
        request.password.expose_secret(),
    );
    entry.collection = request.collection;
    entry.url = request.url;
    entry.notes = request.notes;
    entry.tags = request.tags;
    entry
}
