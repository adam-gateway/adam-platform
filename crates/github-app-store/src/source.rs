//! The operator's [`GithubAppSource`] over the registry itself.

use aap_github_app::{AppRegistry, AppScope, RegistryError};
use aap_ports::{GithubAppRef, GithubAppSource, GithubAppSourceError};
use futures::future::BoxFuture;

/// Finds a person's App in an [`AppRegistry`] the operator reads by itself.
#[derive(Clone)]
pub struct RegistryAppSource<R> {
    registry: R,
}

impl<R: AppRegistry> RegistryAppSource<R> {
    /// Over `registry`.
    pub fn new(registry: R) -> Self {
        Self { registry }
    }
}

fn unavailable(e: RegistryError) -> GithubAppSourceError {
    GithubAppSourceError::Unavailable(Box::new(e))
}

impl<R: AppRegistry> GithubAppSource for RegistryAppSource<R> {
    fn app_of<'a>(
        &'a self,
        person: &'a str,
        kombi: &'a str,
    ) -> BoxFuture<'a, Result<Option<GithubAppRef>, GithubAppSourceError>> {
        Box::pin(async move {
            // An agent whose name is not a Kombi's has none of its own.
            let own = match AppScope::parse("kombi", Some(kombi)) {
                Ok(scope) => self
                    .registry
                    .find(person, &scope)
                    .await
                    .map_err(unavailable)?,
                Err(_) => None,
            };
            let found = match own {
                Some(record) => Some(record),
                None => self
                    .registry
                    .find(person, &AppScope::Person)
                    .await
                    .map_err(unavailable)?,
            };
            Ok(found.map(|record| {
                let (secret_name, secret_key) = record.private_key_secret_ref();
                GithubAppRef {
                    id: record.app_id.to_string(),
                    owners: vec![record.owner_login],
                    secret_name,
                    secret_key: secret_key.to_owned(),
                }
            }))
        })
    }
}
