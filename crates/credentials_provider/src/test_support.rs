use crate::CredentialsProvider;
use anyhow::{Result, anyhow};
use futures::{FutureExt, future::LocalBoxFuture};
use gpui::AsyncApp;
use parking_lot::Mutex;
use std::collections::HashMap;

#[derive(Default)]
pub struct FakeCredentialsProvider {
    pub state: Mutex<FakeCredentials>,
}

#[derive(Default)]
pub struct FakeCredentials {
    pub keys: HashMap<String, Vec<u8>>,
    pub reads: Vec<String>,
    pub fail_reads: bool,
}

impl FakeCredentialsProvider {
    pub fn take_reads(&self) -> Vec<String> {
        let mut reads = std::mem::take(&mut self.state.lock().reads);
        reads.sort();
        reads
    }
}

impl CredentialsProvider for FakeCredentialsProvider {
    fn read_credentials<'a>(
        &'a self,
        url: &'a str,
        _cx: &'a AsyncApp,
    ) -> LocalBoxFuture<'a, Result<Option<(String, Vec<u8>)>>> {
        async move {
            let mut state = self.state.lock();
            state.reads.push(url.to_string());
            if state.fail_reads {
                Err(anyhow!("keyring unavailable"))
            } else {
                Ok(state
                    .keys
                    .get(url)
                    .cloned()
                    .map(|key| (String::from("Bearer"), key)))
            }
        }
        .boxed_local()
    }

    fn write_credentials<'a>(
        &'a self,
        url: &'a str,
        _username: &'a str,
        password: &'a [u8],
        _cx: &'a AsyncApp,
    ) -> LocalBoxFuture<'a, Result<()>> {
        async move {
            self.state
                .lock()
                .keys
                .insert(url.to_string(), password.to_vec());
            Ok(())
        }
        .boxed_local()
    }

    fn delete_credentials<'a>(
        &'a self,
        url: &'a str,
        _cx: &'a AsyncApp,
    ) -> LocalBoxFuture<'a, Result<()>> {
        async move {
            self.state.lock().keys.remove(url);
            Ok(())
        }
        .boxed_local()
    }
}
