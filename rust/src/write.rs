//! What generated code needs to write and delete rows as Django does: the values of Django's
//! callable defaults and `auto_now` fields, and the bookkeeping of a delete that follows `on_delete`.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;

use sea_orm::prelude::{Date, DateTimeWithTimeZone, Time, Uuid};

use crate::BridgeError;

/// `django.utils.timezone.now()` with `USE_TZ = True`: the current moment, in UTC.
pub fn now() -> DateTimeWithTimeZone {
    chrono::Utc::now().fixed_offset()
}

/// What a `DateField(auto_now…)` stores: Django takes `datetime.date.today()`, the date in the
/// process's time zone, which Django sets to `TIME_ZONE`; this takes it in this process's (`TZ`).
pub fn today() -> Date {
    chrono::Local::now().date_naive()
}

/// What a `TimeField(auto_now…)` stores: the time of day in the process's time zone, as `today`.
pub fn time_now() -> Time {
    chrono::Local::now().time()
}

/// `uuid.uuid4()`.
pub fn uuid4() -> Uuid {
    Uuid::new_v4()
}

/// The future of a generated `delete_rows`, which calls the `delete_rows` of other models.
pub type DeleteFuture<'a> = Pin<Box<dyn Future<Output = Result<u64, BridgeError>> + Send + 'a>>;

/// The state of one delete across models: the rows already visited, so a cycle of `CASCADE`
/// relations ends, and the rows that `RESTRICT` a delete, which are allowed only when the same
/// delete removes them too (as Django allows them).
#[derive(Debug, Default)]
pub struct Deletion {
    seen: HashSet<(&'static str, String)>,
    restricted: Vec<Restricted>,
}

#[derive(Debug)]
struct Restricted {
    model: &'static str,
    by: &'static str,
    from: &'static str,
    key: String,
}

impl Deletion {
    /// Whether the row of `model` (an `app.Model` label) with primary key `key` is new to this
    /// delete; it is marked visited.
    pub fn visit(&mut self, model: &'static str, key: String) -> bool {
        self.seen.insert((model, key))
    }

    /// Rows of `from` whose relation `by` restricts deleting rows of `model`.
    pub fn restrict(
        &mut self,
        model: &'static str,
        by: &'static str,
        from: &'static str,
        keys: impl IntoIterator<Item = String>,
    ) {
        self.restricted
            .extend(keys.into_iter().map(|key| Restricted {
                model,
                by,
                from,
                key,
            }));
    }

    /// Once every row is visited: refused when a restricting row is not deleted as well.
    pub fn finish(&self) -> Result<(), BridgeError> {
        match self
            .restricted
            .iter()
            .find(|r| !self.seen.contains(&(r.from, r.key.clone())))
        {
            Some(r) => Err(BridgeError::Protected {
                model: r.model,
                by: r.by,
            }),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_visited_once() {
        let mut deletion = Deletion::default();
        assert!(deletion.visit("shop.Category", "a".into()));
        assert!(!deletion.visit("shop.Category", "a".into()));
        assert!(deletion.visit("shop.Shop", "a".into()));
    }

    #[test]
    fn a_restricting_row_that_is_deleted_too_is_allowed() {
        let mut deletion = Deletion::default();
        deletion.restrict(
            "shop.Shop",
            "shop.Product.keeper",
            "shop.Product",
            ["7".to_owned()],
        );
        deletion.visit("shop.Product", "7".into());
        assert!(deletion.finish().is_ok());
    }

    #[test]
    fn a_restricting_row_that_stays_refuses() {
        let mut deletion = Deletion::default();
        deletion.visit("shop.Product", "7".into());
        deletion.restrict(
            "shop.Shop",
            "shop.Product.keeper",
            "shop.Product",
            ["7".to_owned(), "8".to_owned()],
        );
        assert!(matches!(
            deletion.finish(),
            Err(BridgeError::Protected {
                model: "shop.Shop",
                by: "shop.Product.keeper"
            })
        ));
    }

    #[test]
    fn now_is_utc_and_uuid4_is_random() {
        let (a, b) = (now(), now());
        assert!(a <= b);
        assert_eq!(a.offset().local_minus_utc(), 0);
        assert_ne!(uuid4(), uuid4());
        assert_eq!(uuid4().get_version_num(), 4);
    }
}
