//! Serde reads over the generated D1 bindings, standing in for `worker::D1Result::results`
//! and the typed `first`/`raw` of 0.9: the generated methods return JS rows, these decode
//! them into any `DeserializeOwned` type.

use serde::de::DeserializeOwned;
use wasm_bindgen::JsValue;

use crate::{D1PreparedStatement, D1Result, Result};

impl D1Result {
    /// The result rows decoded into `T`.
    pub fn results_into<T: DeserializeOwned>(&self) -> Result<Vec<T>> {
        self.results()
            .into_iter()
            .map(|row| Ok(serde_wasm_bindgen::from_value(row)?))
            .collect()
    }
}

impl D1PreparedStatement {
    /// The first row (or the named column of it) decoded into `T`; `None` when the
    /// query returns no rows or, with `col_name`, when that column is `NULL`.
    pub async fn first_into<T: DeserializeOwned>(
        &self,
        col_name: Option<&str>,
    ) -> Result<Option<T>> {
        let value = match col_name {
            Some(col) => self.first_with_col_name_typed::<JsValue>(col).await?,
            None => self.first_typed::<JsValue>().await?,
        };
        Ok(value.map(serde_wasm_bindgen::from_value).transpose()?)
    }

    /// Every row as an array of column values, each decoded into `T`.
    pub async fn raw_into<T: DeserializeOwned>(&self) -> Result<Vec<Vec<T>>> {
        self.raw()
            .await?
            .into_iter()
            .map(|row| Ok(serde_wasm_bindgen::from_value(row.into())?))
            .collect()
    }
}
