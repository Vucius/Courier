use courier_proto::ThreadSummary;
use courier_storage::Storage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchFilter {
    From(String),
    To(String),
    Subject(String),
    Account(String),
    Folder(String),
    HasAttachment,
    IsUnread,
    IsStarred,
    Before(String),
    After(String),
    Keyword(String),
}

#[derive(Debug, Clone)]
pub struct SearchIndex {
    storage: Storage,
}

impl SearchIndex {
    pub fn new(storage: Storage) -> Self {
        Self { storage }
    }

    pub async fn query(&self, query: &str) -> Vec<ThreadSummary> {
        let filters = parse_query(query);
        let terms = searchable_terms(&filters);

        let mut results = if terms.is_empty() {
            self.storage.list_threads().unwrap_or_default()
        } else {
            self.storage
                .search_threads(&terms.join(" "))
                .unwrap_or_default()
        };

        results.retain(|thread| matches_filters(thread, &filters));
        results
    }
}

pub fn parse_query(query: &str) -> Vec<SearchFilter> {
    query
        .split_whitespace()
        .map(|token| {
            if let Some(value) = token.strip_prefix("from:") {
                SearchFilter::From(value.to_string())
            } else if let Some(value) = token.strip_prefix("to:") {
                SearchFilter::To(value.to_string())
            } else if let Some(value) = token.strip_prefix("subject:") {
                SearchFilter::Subject(value.to_string())
            } else if let Some(value) = token.strip_prefix("account:") {
                SearchFilter::Account(value.to_string())
            } else if let Some(value) = token.strip_prefix("folder:") {
                SearchFilter::Folder(value.to_string())
            } else if token == "has:attachment" {
                SearchFilter::HasAttachment
            } else if token == "is:unread" {
                SearchFilter::IsUnread
            } else if token == "is:starred" {
                SearchFilter::IsStarred
            } else if let Some(value) = token.strip_prefix("before:") {
                SearchFilter::Before(value.to_string())
            } else if let Some(value) = token.strip_prefix("after:") {
                SearchFilter::After(value.to_string())
            } else {
                SearchFilter::Keyword(token.to_string())
            }
        })
        .collect()
}

fn searchable_terms(filters: &[SearchFilter]) -> Vec<String> {
    filters
        .iter()
        .filter_map(|filter| match filter {
            SearchFilter::Keyword(value)
            | SearchFilter::From(value)
            | SearchFilter::To(value)
            | SearchFilter::Subject(value) => Some(value.clone()),
            SearchFilter::Account(_)
            | SearchFilter::Folder(_)
            | SearchFilter::HasAttachment
            | SearchFilter::IsUnread
            | SearchFilter::IsStarred
            | SearchFilter::Before(_)
            | SearchFilter::After(_) => None,
        })
        .collect()
}

fn matches_filters(thread: &ThreadSummary, filters: &[SearchFilter]) -> bool {
    filters.iter().all(|filter| match filter {
        SearchFilter::Keyword(value) => contains_anywhere(thread, value),
        SearchFilter::From(value) => thread.sender.to_lowercase().contains(&value.to_lowercase()),
        SearchFilter::To(value) => thread.to.iter().any(|to| to.to_lowercase().contains(&value.to_lowercase())),
        SearchFilter::Subject(value) => thread
            .subject
            .to_lowercase()
            .contains(&value.to_lowercase()),
        SearchFilter::Account(value) => thread.account_id.0 == *value,
        SearchFilter::IsUnread => thread.unread,
        SearchFilter::HasAttachment => thread.has_attachment,
        SearchFilter::IsStarred => thread.is_starred,
        SearchFilter::Folder(_) => true, // Folder filtering is typically handled at the SQL query level by restricting mailbox
        SearchFilter::Before(value) => {
            if let Some(ts) = parse_date_to_timestamp(value) {
                thread.last_message_ts < ts
            } else {
                true
            }
        }
        SearchFilter::After(value) => {
            if let Some(ts) = parse_date_to_timestamp(value) {
                thread.last_message_ts > ts
            } else {
                true
            }
        }
    })
}

fn contains_anywhere(thread: &ThreadSummary, value: &str) -> bool {
    let value = value.to_lowercase();
    thread.subject.to_lowercase().contains(&value)
        || thread.sender.to_lowercase().contains(&value)
        || thread.snippet.to_lowercase().contains(&value)
}

fn parse_date_to_timestamp(date: &str) -> Option<i64> {
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let year: i32 = parts[0].parse().ok()?;
    let month: u32 = parts[1].parse().ok()?;
    let day: u32 = parts[2].parse().ok()?;

    if !(1970..=2100).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut days = 0;
    for y in 1970..year {
        days += if is_leap_year(y) { 366 } else { 365 };
    }
    for m in 1..month {
        days += days_in_month(year, m);
    }
    days += day - 1;

    Some((days as i64) * 86400)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap_year(year) { 29 } else { 28 },
        _ => 31,
    }
}
