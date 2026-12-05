//! iCalendar and vCard handling for etesync-dav: a lossless content-line layer, validation of
//! uploaded objects (with the client workarounds Radicale carries), CalDAV/CardDAV filters,
//! recurrence expansion, free-busy, and vCard 3.0/4.0 conversion.

pub mod contentline;
pub mod expand;
pub mod filter;
pub mod ical;
pub mod vcard;
