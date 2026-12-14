// Created once by django_orm_bridge. This file is yours; it is never overwritten.

use super::{Model, ProductShared};

impl ProductShared for Model {
    // the owner's override, as 0.2's README documents it: the generated body through Generated
    fn tier(&self) -> String {
        if self.price_cents < 0 { "refund".into() } else { super::Generated(self).tier() }
    }
}

#[cfg(feature = "seaorm")]
#[sea_orm::entity::prelude::async_trait::async_trait]
impl sea_orm::ActiveModelBehavior for super::ActiveModel {
    async fn before_save<C: sea_orm::ConnectionTrait>(mut self, _db: &C, insert: bool) -> Result<Self, sea_orm::DbErr> {
        super::apply_write_defaults(&mut self, insert);
        Ok(self)
    }
}
