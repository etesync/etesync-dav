//! The storage interface the DAV layer talks to. The DAV layer knows nothing about etebase; the
//! `etesync-dav-store` crate implements this on top of it.

use async_trait::async_trait;

/// What a collection holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CollectionKind {
    /// A calendar of events (VEVENT).
    Calendar,
    /// A task list (VTODO).
    Tasks,
    /// An address book (VCARD).
    AddressBook,
}

impl CollectionKind {
    /// Radicale's collection "tag".
    pub fn tag(self) -> &'static str {
        match self {
            CollectionKind::Calendar | CollectionKind::Tasks => "VCALENDAR",
            CollectionKind::AddressBook => "VADDRESSBOOK",
        }
    }
    pub fn is_calendar(self) -> bool {
        self != CollectionKind::AddressBook
    }
    /// The supported calendar component.
    pub fn component(self) -> Option<&'static str> {
        match self {
            CollectionKind::Calendar => Some("VEVENT"),
            CollectionKind::Tasks => Some("VTODO"),
            CollectionKind::AddressBook => None,
        }
    }
    pub fn item_extension(self) -> &'static str {
        if self.is_calendar() { "ics" } else { "vcf" }
    }
}

/// A collection as the DAV layer sees it.
#[derive(Clone, Debug)]
pub struct CollectionInfo {
    /// The path segment under the user's home.
    pub id: String,
    pub kind: CollectionKind,
    pub displayname: Option<String>,
    pub description: Option<String>,
    /// `#RRGGBB` or `#RRGGBBAA`.
    pub color: Option<String>,
    pub read_only: bool,
    /// Changes whenever the collection's contents change (getctag, collection ETag).
    pub ctag: String,
    /// Opaque sync token for sync-collection.
    pub sync_token: String,
    /// Other dead properties set with PROPPATCH (`"{ns}name"` → value).
    pub extra_props: Vec<(String, String)>,
    /// HTTP date of the last change, if known.
    pub last_modified: Option<String>,
}

/// A stored item.
#[derive(Clone, Debug)]
pub struct Item {
    /// The resource name within the collection.
    pub href: String,
    /// Unquoted entity tag.
    pub etag: String,
    pub content: String,
    /// HTTP date of the last change, if known.
    pub last_modified: Option<String>,
}

/// Preconditions for writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Precondition {
    None,
    /// The current ETag must be one of these (unquoted).
    IfMatch(Vec<String>),
    /// The resource must not exist (`If-None-Match: *`).
    IfNoneMatchAny,
}

#[derive(Clone, Debug)]
pub struct PutOutcome {
    pub created: bool,
    pub etag: String,
}

/// Changes since a sync token.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub new_token: String,
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
}

/// A PROPPATCH-style change to a collection's properties (`None` = remove).
#[derive(Clone, Debug, Default)]
pub struct CollectionPatch {
    pub displayname: Option<Option<String>>,
    pub description: Option<Option<String>>,
    pub color: Option<Option<String>>,
    /// Other properties (`"{ns}name"`).
    pub extra: Vec<(String, Option<String>)>,
}

/// A new collection.
#[derive(Clone, Debug)]
pub struct NewCollection {
    pub id: String,
    pub kind: CollectionKind,
    pub patch: CollectionPatch,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
    #[error("precondition failed")]
    PreconditionFailed,
    #[error("forbidden")]
    Forbidden,
    #[error("conflict")]
    Conflict,
    #[error("invalid sync token")]
    InvalidSyncToken,
    #[error("bad request: {0}")]
    BadRequest(String),
    /// Temporarily unavailable (e.g. still being fetched for the first time): retry after the
    /// given number of seconds.
    #[error("temporarily unavailable: {message}")]
    Unavailable { message: String, retry_after: u64 },
    #[error(transparent)]
    Internal(#[from] anyhow_like::Error),
}

/// A tiny boxed error type so the trait doesn't force a dependency on `anyhow`.
pub mod anyhow_like {
    #[derive(Debug)]
    pub struct Error(pub Box<dyn std::error::Error + Send + Sync>);
    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            self.0.fmt(f)
        }
    }
    impl std::error::Error for Error {}
    impl Error {
        pub fn msg(m: impl Into<String>) -> Self {
            Error(m.into().into())
        }
    }
}

impl StoreError {
    pub fn internal(e: impl std::fmt::Display) -> Self {
        StoreError::Internal(anyhow_like::Error::msg(e.to_string()))
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// Storage backing the DAV layer. All operations are scoped to an authenticated user.
#[async_trait]
pub trait Store: Send + Sync + 'static {
    /// Check DAV credentials. Returns the canonical user name on success.
    async fn authenticate(&self, user: &str, password: &str) -> Option<String>;

    /// Called before serving a request for `user`: gives the store a chance to sync (bounded
    /// wait) so clients see fresh data.
    async fn begin_request(&self, user: &str);

    async fn collections(&self, user: &str) -> StoreResult<Vec<CollectionInfo>>;

    async fn collection(&self, user: &str, id: &str) -> StoreResult<Option<CollectionInfo>> {
        Ok(self
            .collections(user)
            .await?
            .into_iter()
            .find(|c| c.id == id))
    }

    /// All items of a collection.
    async fn items(&self, user: &str, col: &str) -> StoreResult<Vec<Item>>;

    /// The requested items (`None` for missing ones), in the order asked.
    async fn get_items(
        &self,
        user: &str,
        col: &str,
        hrefs: &[String],
    ) -> StoreResult<Vec<(String, Option<Item>)>>;

    /// The href of the item with this object UID, if any.
    async fn find_uid(&self, user: &str, col: &str, uid: &str) -> StoreResult<Option<String>>;

    /// Create or replace an item. `uid` is the validated object UID of `content`.
    async fn put_item(
        &self,
        user: &str,
        col: &str,
        href: &str,
        uid: &str,
        content: &str,
        pre: Precondition,
    ) -> StoreResult<PutOutcome>;

    async fn delete_item(
        &self,
        user: &str,
        col: &str,
        href: &str,
        pre: Precondition,
    ) -> StoreResult<()>;

    async fn create_collection(&self, user: &str, new: NewCollection) -> StoreResult<()>;

    async fn update_collection(
        &self,
        user: &str,
        col: &str,
        patch: CollectionPatch,
    ) -> StoreResult<()>;

    async fn delete_collection(&self, user: &str, col: &str) -> StoreResult<()>;

    /// Changes since `token` (`None` = initial sync: everything is "changed").
    async fn changes_since(
        &self,
        user: &str,
        col: &str,
        token: Option<&str>,
    ) -> StoreResult<Changes>;
}
