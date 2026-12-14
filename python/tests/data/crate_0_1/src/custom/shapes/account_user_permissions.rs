// Created once by django_orm_bridge. This file is yours; it is never overwritten.

use sea_orm::entity::prelude::async_trait::async_trait;
use sea_orm::entity::prelude::*;

use super::{ActiveModel, Model, AccountUserPermissionsShared, apply_write_defaults};

impl AccountUserPermissionsShared for Model {}

#[async_trait]
impl ActiveModelBehavior for ActiveModel {
    async fn before_save<C: ConnectionTrait>(mut self, _db: &C, insert: bool) -> Result<Self, DbErr> {
        apply_write_defaults(&mut self, insert);
        Ok(self)
    }
}
