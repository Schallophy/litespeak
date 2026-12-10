//! The three ServerQuery transports: raw TCP, HTTP and SSH.

#[path = "query_live.rs"]
mod query_live;
#[path = "ssh_query_live.rs"]
mod ssh_query_live;
#[path = "webquery_live.rs"]
mod webquery_live;
