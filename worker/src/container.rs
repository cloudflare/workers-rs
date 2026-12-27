use js_sys::futures::JsFuture;
use js_sys::{Array, Map, Object, Reflect};
use wasm_bindgen::prelude::*;

use crate::{Error, Fetcher, Result};

#[derive(Debug)]
pub struct Container {
    pub(super) inner: worker_sys::Container,
}

impl Container {
    pub fn running(&self) -> bool {
        self.inner.running()
    }

    pub fn start(&self, options: Option<ContainerStartupOptions>) -> Result<()> {
        let options = match options {
            Some(options) => startup_options_to_js(options)?,
            None => JsValue::undefined(),
        };
        self.inner.start(&options).map_err(|e| e.into())
    }

    pub async fn wait_for_exit(&self) -> Result<()> {
        let promise = self.inner.monitor();
        JsFuture::from(promise).await?;
        Ok(())
    }

    pub async fn destroy(&self, error: Option<&str>) -> Result<()> {
        let promise = self.inner.destroy(error);
        JsFuture::from(promise).await?;
        Ok(())
    }

    pub fn signal(&self, signo: i32) -> Result<()> {
        self.inner.signal(signo).map_err(|e| e.into())
    }

    pub fn get_tcp_port(&self, port: u16) -> Result<Fetcher> {
        self.inner
            .get_tcp_port(port)
            .map(|f| f.into())
            .map_err(|e| e.into())
    }

    pub async fn intercept_outbound_http(&self, target: &str, worker: &Fetcher) -> Result<()> {
        let promise = self
            .inner
            .intercept_outbound_http(target, worker.as_ref().unchecked_ref())?;
        JsFuture::from(promise).await?;
        Ok(())
    }

    pub async fn intercept_all_outbound_http(&self, worker: &Fetcher) -> Result<()> {
        let promise = self
            .inner
            .intercept_all_outbound_http(worker.as_ref().unchecked_ref())?;
        JsFuture::from(promise).await?;
        Ok(())
    }

    pub async fn intercept_outbound_https(&self, target: &str, worker: &Fetcher) -> Result<()> {
        let promise = self
            .inner
            .intercept_outbound_https(target, worker.as_ref().unchecked_ref())?;
        JsFuture::from(promise).await?;
        Ok(())
    }
}

unsafe impl Sync for Container {}
unsafe impl Send for Container {}

impl From<worker_sys::Container> for Container {
    fn from(inner: worker_sys::Container) -> Self {
        Self { inner }
    }
}

impl AsRef<JsValue> for Container {
    fn as_ref(&self) -> &JsValue {
        &self.inner
    }
}

impl From<Container> for JsValue {
    fn from(container: Container) -> Self {
        JsValue::from(container.inner)
    }
}

impl JsCast for Container {
    fn instanceof(val: &JsValue) -> bool {
        val.is_instance_of::<worker_sys::Container>()
    }

    fn unchecked_from_js(val: JsValue) -> Self {
        Self { inner: val.into() }
    }

    fn unchecked_from_js_ref(val: &JsValue) -> &Self {
        unsafe { &*(val as *const JsValue as *const Self) }
    }
}

#[wasm_bindgen(getter_with_clone)]
#[derive(Debug, Clone)]
pub struct ContainerStartupOptions {
    pub entrypoint: Vec<String>,
    #[wasm_bindgen(js_name = "enableInternet")]
    pub enable_internet: Option<bool>,
    pub env: Map,
}

impl ContainerStartupOptions {
    pub fn new() -> ContainerStartupOptions {
        ContainerStartupOptions {
            entrypoint: Vec::new(),
            enable_internet: None,
            env: Map::new(),
        }
    }

    pub fn set_entrypoint(&mut self, entrypoint: &[&str]) {
        self.entrypoint = entrypoint.iter().map(|s| s.to_string()).collect();
    }

    pub fn enable_internet(&mut self, enable_internet: bool) {
        self.enable_internet = Some(enable_internet);
    }

    pub fn add_env(&mut self, key: &str, value: &str) {
        self.env
            .set(&JsValue::from_str(key), &JsValue::from_str(value));
    }
}

// Containers expects env as a plain record, not a JavaScript Map.
fn startup_options_to_js(options: ContainerStartupOptions) -> Result<JsValue> {
    let startup_options = Object::new();

    if !options.entrypoint.is_empty() {
        let entrypoint = Array::new();
        for argument in options.entrypoint {
            entrypoint.push(&JsValue::from_str(&argument));
        }
        set_option(&startup_options, "entrypoint", entrypoint.as_ref())?;
    }

    if let Some(enable_internet) = options.enable_internet {
        set_option(
            &startup_options,
            "enableInternet",
            &JsValue::from_bool(enable_internet),
        )?;
    }

    if options.env.size() != 0 {
        let env = Object::from_entries(&options.env)?;
        set_option(&startup_options, "env", env.as_ref())?;
    }

    Ok(startup_options.into())
}

fn set_option(target: &Object, key: &str, value: &JsValue) -> Result<()> {
    if Reflect::set(target.as_ref(), &JsValue::from_str(key), value)? {
        Ok(())
    } else {
        Err(Error::RustError(format!(
            "Failed to set container startup option `{key}`"
        )))
    }
}

impl From<ContainerStartupOptions> for Object {
    fn from(options: ContainerStartupOptions) -> Self {
        Object::from(
            startup_options_to_js(options).expect("container startup options must be serializable"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::*;

    #[wasm_bindgen_test]
    fn startup_options_include_plain_env_record_and_other_set_options() {
        let mut options = ContainerStartupOptions::new();
        options.set_entrypoint(&["/app/server"]);
        options.enable_internet(true);
        options.add_env("APP_ENV", "test");

        let options = startup_options_to_js(options).unwrap();
        let env = Reflect::get(&options, &"env".into()).unwrap();
        let entrypoint = Array::from(&Reflect::get(&options, &"entrypoint".into()).unwrap());

        assert_eq!(
            Reflect::get(&env, &"APP_ENV".into()).unwrap().as_string(),
            Some("test".to_string())
        );
        assert_eq!(
            entrypoint.get(0).as_string(),
            Some("/app/server".to_string())
        );
        assert_eq!(
            Reflect::get(&options, &"enableInternet".into())
                .unwrap()
                .as_bool(),
            Some(true)
        );
    }
}
