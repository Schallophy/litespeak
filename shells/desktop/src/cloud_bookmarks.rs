//! View models for the account library's bookmark and folder reports.

use litespeak_client::account::AccountReport;
use serde_json::Value;

#[derive(Clone)]
pub(crate) struct BookmarkRow {
    pub(crate) uuid: String,
    pub(crate) name: String,
    pub(crate) address: String,
    pub(crate) nickname: String,
    pub(crate) writable: bool,
}

pub(crate) enum Row {
    Folder { name: String, depth: usize },
    Bookmark { bookmark: BookmarkRow, depth: usize },
}

pub(crate) fn rows(report: &AccountReport) -> Vec<Row> {
    let mut bookmarks: Vec<_> = report
        .items
        .iter()
        .filter_map(bookmark_row)
        .map(Some)
        .collect();
    let mut rows = Vec::new();
    if let Some(entries) = report.hierarchy["entries"].as_array() {
        for entry in entries {
            let depth = entry["depth"].as_u64().unwrap_or(0).min(12) as usize;
            if entry["folderFor"]
                .as_str()
                .is_some_and(|class| class.eq_ignore_ascii_case("bookmark"))
            {
                if let Some(name) = entry["name"].as_str() {
                    rows.push(Row::Folder {
                        name: name.to_owned(),
                        depth,
                    });
                }
            } else if let Some(uuid) = entry["uuid"].as_str()
                && let Some(slot) = bookmarks
                    .iter_mut()
                    .find(|slot| slot.as_ref().is_some_and(|bookmark| bookmark.uuid == uuid))
                && let Some(bookmark) = slot.take()
            {
                rows.push(Row::Bookmark { bookmark, depth });
            }
        }
    }
    rows.extend(
        bookmarks
            .into_iter()
            .flatten()
            .map(|bookmark| Row::Bookmark { bookmark, depth: 0 }),
    );
    rows
}

fn bookmark_row(item: &Value) -> Option<BookmarkRow> {
    if item["deleted"].as_bool().unwrap_or(false) {
        return None;
    }
    let bookmark = item["bookmark"].as_object()?;
    let value = |key| bookmark.get(key).and_then(Value::as_str).unwrap_or("");
    let host = value("address");
    let port = bookmark.get("port").and_then(Value::as_u64).unwrap_or(0);
    let address = endpoint(
        host,
        if port == 0 {
            9987
        } else {
            u16::try_from(port).ok()?
        },
    );
    let name = value("name");
    let uuid = item["uuid"].as_str()?.to_owned();
    if uuid.is_empty() || host.trim().is_empty() {
        return None;
    }
    Some(BookmarkRow {
        uuid,
        name: if name.is_empty() {
            address.clone()
        } else {
            name.to_owned()
        },
        address,
        nickname: value("nickname").to_owned(),
        writable: item["writable"].as_bool().unwrap_or(false),
    })
}

pub(crate) fn bookmark_address(
    bookmark: &litespeak_client::account::sync::Bookmark,
) -> Option<String> {
    let port = if bookmark.port == 0 {
        9987
    } else {
        u16::try_from(bookmark.port).ok()?
    };
    Some(endpoint(&bookmark.address, port))
}

fn endpoint(host: &str, port: u16) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        return format!("[{host}]:{port}");
    }
    if port == 9987 {
        return host.to_owned();
    }
    if host.parse::<std::net::SocketAddr>().is_ok()
        || host
            .split_once(':')
            .is_some_and(|(host, port)| !host.contains(':') && port.parse::<u16>().is_ok())
    {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    }
}

pub(crate) fn split_endpoint(endpoint: &str) -> Option<(&str, u16)> {
    let endpoint = endpoint.trim();
    if endpoint.is_empty()
        || endpoint.contains(['/', '?', '#', '@'])
        || endpoint.chars().any(char::is_whitespace)
    {
        return None;
    }
    if let Some(bracketed) = endpoint.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        let port = if suffix.is_empty() {
            9987
        } else {
            suffix.strip_prefix(':')?.parse::<u16>().ok()?
        };
        return (port != 0).then_some((host, port));
    }
    match endpoint.split_once(':') {
        None => Some((endpoint, 9987)),
        Some(_) if endpoint.parse::<std::net::Ipv6Addr>().is_ok() => Some((endpoint, 9987)),
        Some((host, port)) => {
            let port = port.parse::<u16>().ok()?;
            (!host.is_empty() && port != 0).then_some((host, port))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(uuid: &str, address: &str, port: u16) -> Value {
        json!({"uuid":uuid,"writable":true,"bookmark":{"address":address,"port":port,"name":uuid}})
    }

    #[test]
    fn bookmarks_follow_cloud_folder_order_and_keep_unplaced_items() {
        let report = AccountReport {
            items: vec![
                item("bookmark-1", "one.example.com", 9987),
                item("bookmark-2", "::1", 9988),
            ],
            hierarchy: json!({"entries":[
                {"uuid":"folder-1","folderFor":"BOOKMARK","depth":0,"name":"Friends"},
                {"uuid":"bookmark-2","depth":1}
            ]}),
            ..Default::default()
        };
        let rows = rows(&report);
        assert!(matches!(&rows[0], Row::Folder { name, depth: 0 } if name == "Friends"));
        assert!(
            matches!(&rows[1], Row::Bookmark { bookmark, depth: 1 } if bookmark.address == "[::1]:9988")
        );
        assert!(
            matches!(&rows[2], Row::Bookmark { bookmark, depth: 0 } if bookmark.uuid == "bookmark-1")
        );
    }

    #[test]
    fn cloud_write_splits_explicit_ports_without_breaking_ipv6() {
        assert_eq!(split_endpoint("example.com"), Some(("example.com", 9987)));
        assert_eq!(
            split_endpoint("example.com:9988"),
            Some(("example.com", 9988))
        );
        assert_eq!(split_endpoint("[::1]:9999"), Some(("::1", 9999)));
        assert_eq!(split_endpoint("::1"), Some(("::1", 9987)));
        assert_eq!(split_endpoint("example.com:0"), None);
        assert_eq!(split_endpoint("example.com?channel=Lobby"), None);
    }
}
