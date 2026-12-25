use courier_proto::{MailboxId, ThreadSummary};
use courier_storage::{SearchQueryPlan, Storage, plan_search_query};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchStrategy {
    ListAll,
    FtsTrigram,
    ShortTermLikeFallback,
    HybridTrigramAndLike,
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
        self.query_in_mailbox(query, None).await.unwrap_or_default()
    }

    pub async fn query_in_mailbox(
        &self,
        query: &str,
        mailbox_id: Option<&MailboxId>,
    ) -> courier_storage::Result<Vec<ThreadSummary>> {
        let filters = parse_query(query);
        let terms = searchable_terms(&filters);

        let mut results = if terms.is_empty() {
            self.storage.list_threads_for_mailbox(mailbox_id)?
        } else {
            self.storage
                .search_threads_for_mailbox(&terms.join(" "), mailbox_id)?
        };

        results.retain(|thread| matches_filters(thread, &filters));
        Ok(results)
    }
}

pub fn plan_query(query: &str) -> SearchQueryPlan {
    let filters = parse_query(query);
    let terms = searchable_terms(&filters);
    plan_search_query(&terms.join(" "))
}

pub fn query_strategy(query: &str) -> SearchStrategy {
    let plan = plan_query(query);
    match (plan.fts_terms.is_empty(), plan.short_terms.is_empty()) {
        (true, true) => SearchStrategy::ListAll,
        (false, true) => SearchStrategy::FtsTrigram,
        (true, false) => SearchStrategy::ShortTermLikeFallback,
        (false, false) => SearchStrategy::HybridTrigramAndLike,
    }
}

pub fn parse_query(query: &str) -> Vec<SearchFilter> {
    query
        .split_whitespace()
        .filter_map(|token| {
            if let Some(value) = token.strip_prefix("from:") {
                (!value.is_empty()).then(|| SearchFilter::From(value.to_string()))
            } else if let Some(value) = token.strip_prefix("to:") {
                (!value.is_empty()).then(|| SearchFilter::To(value.to_string()))
            } else if let Some(value) = token.strip_prefix("subject:") {
                (!value.is_empty()).then(|| SearchFilter::Subject(value.to_string()))
            } else if let Some(value) = token.strip_prefix("account:") {
                (!value.is_empty()).then(|| SearchFilter::Account(value.to_string()))
            } else if let Some(value) = token.strip_prefix("folder:") {
                (!value.is_empty()).then(|| SearchFilter::Folder(value.to_string()))
            } else if token == "has:attachment" {
                Some(SearchFilter::HasAttachment)
            } else if token == "is:unread" {
                Some(SearchFilter::IsUnread)
            } else if token == "is:starred" {
                Some(SearchFilter::IsStarred)
            } else if let Some(value) = token.strip_prefix("before:") {
                (!value.is_empty()).then(|| SearchFilter::Before(value.to_string()))
            } else if let Some(value) = token.strip_prefix("after:") {
                (!value.is_empty()).then(|| SearchFilter::After(value.to_string()))
            } else {
                Some(SearchFilter::Keyword(token.to_string()))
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
        // Keyword matching (including full message body, FTS5 trigram >= 3 chars,
        // and < 3 char LIKE fallback) is enforced at the SQLite query boundary.
        SearchFilter::Keyword(_) => true,
        SearchFilter::From(value) => thread.sender.to_lowercase().contains(&value.to_lowercase()),
        SearchFilter::To(value) => thread
            .to
            .iter()
            .any(|to| to.to_lowercase().contains(&value.to_lowercase())),
        SearchFilter::Subject(value) => thread
            .subject
            .to_lowercase()
            .contains(&value.to_lowercase()),
        SearchFilter::Account(value) => thread.account_id.0 == *value,
        SearchFilter::IsUnread => thread.unread,
        SearchFilter::HasAttachment => thread.has_attachment,
        SearchFilter::IsStarred => thread.is_starred,
        SearchFilter::Folder(_) => true,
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
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::path::PathBuf;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};
    use std::time::{SystemTime, UNIX_EPOCH};

    use courier_proto::{
        AccountId, AccountSummary, MailboxRole, MailboxSummary, MessageBody, MessageId,
        ProviderKind, ThreadId,
    };

    use super::*;

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("SearchIndex futures should resolve immediately"),
        }
    }

    fn test_data_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();

        std::env::current_dir()
            .expect("current dir")
            .join("target")
            .join("courier-search-tests")
            .join(format!("{name}-{nonce}"))
    }

    #[test]
    fn query_strategy_classifies_trigram_and_short_terms() {
        assert_eq!(query_strategy("   "), SearchStrategy::ListAll);
        assert_eq!(query_strategy("报销单"), SearchStrategy::FtsTrigram);
        assert_eq!(
            query_strategy("发票"),
            SearchStrategy::ShortTermLikeFallback
        );
        assert_eq!(query_strategy("税"), SearchStrategy::ShortTermLikeFallback);
        assert_eq!(
            query_strategy("from:财务 报销单 发票 is:unread"),
            SearchStrategy::HybridTrigramAndLike
        );
    }

    #[test]
    fn cjk_search_supports_body_matches_short_fallback_and_filters() {
        let data_dir = test_data_dir("cjk-filters");
        let storage = Storage::open(&data_dir).expect("open storage");
        storage.initialize().expect("initialize storage");

        let account = AccountSummary {
            id: AccountId("account:search".to_string()),
            email: "archer@example.test".to_string(),
            provider: ProviderKind::GenericImap,
        };
        let inbox = MailboxSummary {
            id: MailboxId("account:search:inbox".to_string()),
            account_id: account.id.clone(),
            name: "Inbox".to_string(),
            role: MailboxRole::Inbox,
            unread_count: 1,
        };
        storage.upsert_account(&account).expect("upsert account");
        storage.upsert_mailbox(&inbox).expect("upsert mailbox");

        let thread = ThreadSummary {
            id: ThreadId("thread:search:cn".to_string()),
            account_id: account.id.clone(),
            subject: "Q1 预算沟通".to_string(),
            sender: "财务团队 <finance@example.test>".to_string(),
            snippet: "请查收最新预算表".to_string(),
            unread: true,
            last_message_ts: 1_780_000_000,
            has_attachment: false,
            is_starred: false,
            to: vec!["archer@example.test".to_string()],
        };
        let body = MessageBody {
            id: MessageId("message:search:cn".to_string()),
            thread_id: thread.id.clone(),
            subject: thread.subject.clone(),
            from: thread.sender.clone(),
            to: thread.to.clone(),
            content_type: "text/plain".to_string(),
            body: "正文补充说明：差旅电子发票与报销单需在下周三前归档，税号已核验。".to_string(),
            attachments: Vec::new(),
        };

        storage.upsert_thread(&thread).expect("upsert thread");
        storage
            .upsert_message(&inbox.id, &thread, &body)
            .expect("upsert message");

        let index = SearchIndex::new(storage);

        let body_only_trigram = block_on(index.query("报销单"));
        assert_eq!(body_only_trigram.len(), 1);
        assert_eq!(body_only_trigram[0].id, thread.id);

        let body_only_short = block_on(index.query("税号"));
        assert_eq!(body_only_short.len(), 1);
        assert_eq!(body_only_short[0].id, thread.id);

        let filtered = block_on(index.query("from:财务 发票 is:unread"));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, thread.id);

        let filtered_out = block_on(index.query("from:法务 发票"));
        assert!(filtered_out.is_empty());

        let mailbox_hits = block_on(index.query_in_mailbox("subject:预算 差旅", Some(&inbox.id)))
            .expect("mailbox search");
        assert_eq!(mailbox_hits.len(), 1);
        assert_eq!(mailbox_hits[0].id, thread.id);

        std::fs::remove_dir_all(data_dir).expect("remove test data");
    }
}
