//! Standalone WASI 0.3 HTTP client bridge (`wasi:http/types@0.3.0` and `wasi:http/client@0.3.0`)
//! over `waos-cap-http`.
//!
//! Default-deny sandbox: processes without `/svc/http` load cleanly and receive
//! `ErrorCode::HttpRequestDenied` on `client.send`. Processes granted an [`HttpHandle`] get full
//! live-revocable streaming HTTP/HTTPS requests.

mod convert;
mod streams;

use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;
use waos_cap_http::{
    CAP_HTTP, DEFAULT_BODY_CHANNEL_CAPACITY, HttpBody, HttpFields, HttpHandle, HttpMethod,
    HttpRequest, HttpRequestOptions, HttpResponse, HttpScheme, RequestOptionsError,
    is_valid_authority, is_valid_path_with_query, is_valid_status_code,
};
use waos_kernel::{HandleId, Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{
    Access, Accessor, FutureReader, HasData, Linker, Resource, StreamReader,
};

use convert::{
    duration_to_nanos, from_wit_method, from_wit_scheme, nanos_to_duration, to_wit_error_code,
    to_wit_header_error, to_wit_method, to_wit_options_error, to_wit_scheme,
};
use streams::{BodyStreamConsumer, TrailersFutureConsumer, TxResultConsumer, split_body};

/// Binds an [`HttpHandle`] into `env` at `/svc/http`.
pub fn with_http(env: ProcessEnv, http: Arc<HttpHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_HTTP), http)
}

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:host;
            world host {
                import wasi:http/types@0.3.0;
                import wasi:http/client@0.3.0;
            }
        ",
        path: [
            "../wasi-clocks/wit/wasi-clocks",
            "wit/wasi-http",
        ],
        imports: {
            "wasi:http/types.[static]request.new": store | trappable,
            "wasi:http/types.[static]request.consume-body": store | trappable,
            "wasi:http/types.[static]response.new": store | trappable,
            "wasi:http/types.[static]response.consume-body": store | trappable,
            "wasi:http/client.send": async | store | trappable,
            default: trappable,
        },
        with: {
            "wasi:http/types.fields": super::FieldsResource,
            "wasi:http/types.request": super::RequestResource,
            "wasi:http/types.request-options": super::RequestOptionsResource,
            "wasi:http/types.response": super::ResponseResource,
        },
    });
}

use bindings::wasi::clocks::types::Duration;
use bindings::wasi::http::client;
use bindings::wasi::http::types::{self, ErrorCode, HeaderError, Method, Scheme};

pub struct FieldsResource {
    inner: Mutex<HttpFields>,
}

impl FieldsResource {
    pub(crate) fn new(fields: HttpFields) -> Self {
        Self {
            inner: Mutex::new(fields),
        }
    }

    pub(crate) fn clone_fields(&self) -> HttpFields {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

pub struct RequestOptionsResource {
    inner: Mutex<(HttpRequestOptions, bool)>,
}

impl RequestOptionsResource {
    fn new(options: HttpRequestOptions, immutable: bool) -> Self {
        Self {
            inner: Mutex::new((options, immutable)),
        }
    }

    fn snapshot(&self) -> HttpRequestOptions {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .0
            .clone()
    }
}

struct RequestInner {
    method: HttpMethod,
    scheme: Option<HttpScheme>,
    authority: Option<String>,
    path_with_query: Option<String>,
    headers: HttpFields,
    options: Option<HttpRequestOptions>,
    body: Option<HttpBody>,
    tx_result: Option<oneshot::Sender<Result<(), ErrorCode>>>,
}

pub struct RequestResource {
    inner: Mutex<RequestInner>,
}

struct ResponseInner {
    status: u16,
    headers: HttpFields,
    body: Option<HttpBody>,
    tx_result: Option<oneshot::Sender<Result<(), ErrorCode>>>,
}

pub struct ResponseResource {
    inner: Mutex<ResponseInner>,
}

impl ResponseResource {
    fn from_host(resp: HttpResponse) -> Self {
        Self {
            inner: Mutex::new(ResponseInner {
                status: resp.status,
                headers: resp.headers.into_immutable(),
                body: Some(resp.body),
                tx_result: None,
            }),
        }
    }
}

pub struct HttpView<'a>(&'a mut ProcessHandle);

impl HttpView<'_> {
    fn fields(&self, rep: &Resource<FieldsResource>) -> wasmtime::Result<Arc<FieldsResource>> {
        self.0
            .handles()
            .get::<FieldsResource>(HandleId::from_raw(rep.rep()))
            .map_err(Into::into)
    }

    fn options(
        &self,
        rep: &Resource<RequestOptionsResource>,
    ) -> wasmtime::Result<Arc<RequestOptionsResource>> {
        self.0
            .handles()
            .get::<RequestOptionsResource>(HandleId::from_raw(rep.rep()))
            .map_err(Into::into)
    }

    fn request(&self, rep: &Resource<RequestResource>) -> wasmtime::Result<Arc<RequestResource>> {
        self.0
            .handles()
            .get::<RequestResource>(HandleId::from_raw(rep.rep()))
            .map_err(Into::into)
    }

    fn response(
        &self,
        rep: &Resource<ResponseResource>,
    ) -> wasmtime::Result<Arc<ResponseResource>> {
        self.0
            .handles()
            .get::<ResponseResource>(HandleId::from_raw(rep.rep()))
            .map_err(Into::into)
    }

    fn take_fields(&self, rep: Resource<FieldsResource>) -> wasmtime::Result<HttpFields> {
        let id = HandleId::from_raw(rep.rep());
        let fields = self.0.handles().get::<FieldsResource>(id)?.clone_fields();
        self.0.handles().close(id)?;
        Ok(fields)
    }

    fn take_options(
        &self,
        rep: Resource<RequestOptionsResource>,
    ) -> wasmtime::Result<HttpRequestOptions> {
        let id = HandleId::from_raw(rep.rep());
        let opts = self
            .0
            .handles()
            .get::<RequestOptionsResource>(id)?
            .snapshot();
        self.0.handles().close(id)?;
        Ok(opts)
    }

    fn take_request(
        &self,
        rep: Resource<RequestResource>,
    ) -> wasmtime::Result<Arc<RequestResource>> {
        let id = HandleId::from_raw(rep.rep());
        let req = self.0.handles().get::<RequestResource>(id)?;
        self.0.handles().close(id)?;
        Ok(req)
    }

    fn take_response(
        &self,
        rep: Resource<ResponseResource>,
    ) -> wasmtime::Result<Arc<ResponseResource>> {
        let id = HandleId::from_raw(rep.rep());
        let resp = self.0.handles().get::<ResponseResource>(id)?;
        self.0.handles().close(id)?;
        Ok(resp)
    }

    fn http_capability(&self) -> Option<Arc<HttpHandle>> {
        self.0
            .namespace()
            .get::<HttpHandle>(&Namespace::service_path(CAP_HTTP))
    }
}

pub struct HttpHost;

impl HasData for HttpHost {
    type Data<'a> = HttpView<'a>;
}

impl types::Host for HttpView<'_> {}

impl types::HostFields for HttpView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<FieldsResource>> {
        let id = self
            .0
            .handles()
            .add(Arc::new(FieldsResource::new(HttpFields::new())))?;
        Ok(Resource::new_own(id.raw()))
    }

    fn from_list(
        &mut self,
        entries: Vec<(String, Vec<u8>)>,
    ) -> wasmtime::Result<Result<Resource<FieldsResource>, HeaderError>> {
        match HttpFields::from_list(entries) {
            Ok(fields) => {
                let id = self
                    .0
                    .handles()
                    .add(Arc::new(FieldsResource::new(fields)))?;
                Ok(Ok(Resource::new_own(id.raw())))
            }
            Err(err) => Ok(Err(to_wit_header_error(err))),
        }
    }

    fn get(
        &mut self,
        self_: Resource<FieldsResource>,
        name: String,
    ) -> wasmtime::Result<Vec<Vec<u8>>> {
        let res = self.fields(&self_)?;
        let values = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&name);
        Ok(values)
    }

    fn has(&mut self, self_: Resource<FieldsResource>, name: String) -> wasmtime::Result<bool> {
        let res = self.fields(&self_)?;
        let present = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .has(&name);
        Ok(present)
    }

    fn set(
        &mut self,
        self_: Resource<FieldsResource>,
        name: String,
        value: Vec<Vec<u8>>,
    ) -> wasmtime::Result<Result<(), HeaderError>> {
        let res = self.fields(&self_)?;
        let out = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .set(name, value)
            .map_err(to_wit_header_error);
        Ok(out)
    }

    fn delete(
        &mut self,
        self_: Resource<FieldsResource>,
        name: String,
    ) -> wasmtime::Result<Result<(), HeaderError>> {
        let res = self.fields(&self_)?;
        let out = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .delete(&name)
            .map_err(to_wit_header_error);
        Ok(out)
    }

    fn get_and_delete(
        &mut self,
        self_: Resource<FieldsResource>,
        name: String,
    ) -> wasmtime::Result<Result<Vec<Vec<u8>>, HeaderError>> {
        let res = self.fields(&self_)?;
        let out = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_and_delete(&name)
            .map_err(to_wit_header_error);
        Ok(out)
    }

    fn append(
        &mut self,
        self_: Resource<FieldsResource>,
        name: String,
        value: Vec<u8>,
    ) -> wasmtime::Result<Result<(), HeaderError>> {
        let res = self.fields(&self_)?;
        let out = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .append(name, value)
            .map_err(to_wit_header_error);
        Ok(out)
    }

    fn copy_all(
        &mut self,
        self_: Resource<FieldsResource>,
    ) -> wasmtime::Result<Vec<(String, Vec<u8>)>> {
        let res = self.fields(&self_)?;
        let entries = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entries()
            .to_vec();
        Ok(entries)
    }

    fn clone(
        &mut self,
        self_: Resource<FieldsResource>,
    ) -> wasmtime::Result<Resource<FieldsResource>> {
        let res = self.fields(&self_)?;
        let cloned = res
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone_mutable();
        let id = self
            .0
            .handles()
            .add(Arc::new(FieldsResource::new(cloned)))?;
        Ok(Resource::new_own(id.raw()))
    }

    fn drop(&mut self, rep: Resource<FieldsResource>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}

impl types::HostRequestOptions for HttpView<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<RequestOptionsResource>> {
        let id = self.0.handles().add(Arc::new(RequestOptionsResource::new(
            HttpRequestOptions::default(),
            false,
        )))?;
        Ok(Resource::new_own(id.raw()))
    }

    fn get_connect_timeout(
        &mut self,
        self_: Resource<RequestOptionsResource>,
    ) -> wasmtime::Result<Option<Duration>> {
        let res = self.options(&self_)?;
        let guard = res.inner.lock().unwrap_or_else(|p| p.into_inner());
        Ok(guard.0.connect_timeout.map(duration_to_nanos))
    }

    fn set_connect_timeout(
        &mut self,
        self_: Resource<RequestOptionsResource>,
        duration: Option<Duration>,
    ) -> wasmtime::Result<Result<(), types::RequestOptionsError>> {
        let res = self.options(&self_)?;
        let mut guard = res.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.1 {
            return Ok(Err(to_wit_options_error(RequestOptionsError::Immutable)));
        }
        guard.0.connect_timeout = duration.map(nanos_to_duration);
        Ok(Ok(()))
    }

    fn get_first_byte_timeout(
        &mut self,
        self_: Resource<RequestOptionsResource>,
    ) -> wasmtime::Result<Option<Duration>> {
        let res = self.options(&self_)?;
        let guard = res.inner.lock().unwrap_or_else(|p| p.into_inner());
        Ok(guard.0.first_byte_timeout.map(duration_to_nanos))
    }

    fn set_first_byte_timeout(
        &mut self,
        self_: Resource<RequestOptionsResource>,
        duration: Option<Duration>,
    ) -> wasmtime::Result<Result<(), types::RequestOptionsError>> {
        let res = self.options(&self_)?;
        let mut guard = res.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.1 {
            return Ok(Err(to_wit_options_error(RequestOptionsError::Immutable)));
        }
        guard.0.first_byte_timeout = duration.map(nanos_to_duration);
        Ok(Ok(()))
    }

    fn get_between_bytes_timeout(
        &mut self,
        self_: Resource<RequestOptionsResource>,
    ) -> wasmtime::Result<Option<Duration>> {
        let res = self.options(&self_)?;
        let guard = res.inner.lock().unwrap_or_else(|p| p.into_inner());
        Ok(guard.0.between_bytes_timeout.map(duration_to_nanos))
    }

    fn set_between_bytes_timeout(
        &mut self,
        self_: Resource<RequestOptionsResource>,
        duration: Option<Duration>,
    ) -> wasmtime::Result<Result<(), types::RequestOptionsError>> {
        let res = self.options(&self_)?;
        let mut guard = res.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.1 {
            return Ok(Err(to_wit_options_error(RequestOptionsError::Immutable)));
        }
        guard.0.between_bytes_timeout = duration.map(nanos_to_duration);
        Ok(Ok(()))
    }

    fn clone(
        &mut self,
        self_: Resource<RequestOptionsResource>,
    ) -> wasmtime::Result<Resource<RequestOptionsResource>> {
        let res = self.options(&self_)?;
        let snapshot = res.snapshot();
        let id = self
            .0
            .handles()
            .add(Arc::new(RequestOptionsResource::new(snapshot, false)))?;
        Ok(Resource::new_own(id.raw()))
    }

    fn drop(&mut self, rep: Resource<RequestOptionsResource>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}

impl types::HostRequest for HttpView<'_> {
    fn get_method(&mut self, self_: Resource<RequestResource>) -> wasmtime::Result<Method> {
        let req = self.request(&self_)?;
        let guard = req.inner.lock().unwrap_or_else(|p| p.into_inner());
        Ok(to_wit_method(&guard.method))
    }

    fn set_method(
        &mut self,
        self_: Resource<RequestResource>,
        method: Method,
    ) -> wasmtime::Result<Result<(), ()>> {
        let method = from_wit_method(method);
        if !method.validate() {
            return Ok(Err(()));
        }
        let req = self.request(&self_)?;
        req.inner.lock().unwrap_or_else(|p| p.into_inner()).method = method;
        Ok(Ok(()))
    }

    fn get_path_with_query(
        &mut self,
        self_: Resource<RequestResource>,
    ) -> wasmtime::Result<Option<String>> {
        let req = self.request(&self_)?;
        Ok(req
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .path_with_query
            .clone())
    }

    fn set_path_with_query(
        &mut self,
        self_: Resource<RequestResource>,
        path_with_query: Option<String>,
    ) -> wasmtime::Result<Result<(), ()>> {
        if let Some(ref p) = path_with_query
            && !is_valid_path_with_query(p)
        {
            return Ok(Err(()));
        }
        let req = self.request(&self_)?;
        req.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .path_with_query = path_with_query;
        Ok(Ok(()))
    }

    fn get_scheme(&mut self, self_: Resource<RequestResource>) -> wasmtime::Result<Option<Scheme>> {
        let req = self.request(&self_)?;
        Ok(req
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .scheme
            .as_ref()
            .map(to_wit_scheme))
    }

    fn set_scheme(
        &mut self,
        self_: Resource<RequestResource>,
        scheme: Option<Scheme>,
    ) -> wasmtime::Result<Result<(), ()>> {
        let scheme = scheme.map(from_wit_scheme);
        if let Some(ref s) = scheme
            && !s.validate()
        {
            return Ok(Err(()));
        }
        let req = self.request(&self_)?;
        req.inner.lock().unwrap_or_else(|p| p.into_inner()).scheme = scheme;
        Ok(Ok(()))
    }

    fn get_authority(
        &mut self,
        self_: Resource<RequestResource>,
    ) -> wasmtime::Result<Option<String>> {
        let req = self.request(&self_)?;
        Ok(req
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .authority
            .clone())
    }

    fn set_authority(
        &mut self,
        self_: Resource<RequestResource>,
        authority: Option<String>,
    ) -> wasmtime::Result<Result<(), ()>> {
        if let Some(ref a) = authority
            && !is_valid_authority(a)
        {
            return Ok(Err(()));
        }
        let req = self.request(&self_)?;
        req.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .authority = authority;
        Ok(Ok(()))
    }

    fn get_options(
        &mut self,
        self_: Resource<RequestResource>,
    ) -> wasmtime::Result<Option<Resource<RequestOptionsResource>>> {
        let req = self.request(&self_)?;
        let maybe_opts = req
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .options
            .clone();
        match maybe_opts {
            Some(opts) => {
                let id = self
                    .0
                    .handles()
                    .add(Arc::new(RequestOptionsResource::new(opts, true)))?;
                Ok(Some(Resource::new_own(id.raw())))
            }
            None => Ok(None),
        }
    }

    fn get_headers(
        &mut self,
        self_: Resource<RequestResource>,
    ) -> wasmtime::Result<Resource<FieldsResource>> {
        let req = self.request(&self_)?;
        let headers = req
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .headers
            .clone()
            .into_immutable();
        let id = self
            .0
            .handles()
            .add(Arc::new(FieldsResource::new(headers)))?;
        Ok(Resource::new_own(id.raw()))
    }

    fn drop(&mut self, rep: Resource<RequestResource>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}

impl types::HostRequestWithStore<WasmProcess> for HttpHost {
    fn new(
        mut access: Access<'_, WasmProcess, Self>,
        headers: Resource<FieldsResource>,
        contents: Option<StreamReader<u8>>,
        trailers: FutureReader<Result<Option<Resource<FieldsResource>>, ErrorCode>>,
        options: Option<Resource<RequestOptionsResource>>,
    ) -> wasmtime::Result<(
        Resource<RequestResource>,
        FutureReader<Result<(), ErrorCode>>,
    )> {
        let headers = access.get().take_fields(headers)?.into_immutable();
        let options = match options {
            Some(opt_res) => Some(access.get().take_options(opt_res)?),
            None => None,
        };
        let (mut body_tx, body) = HttpBody::channel(DEFAULT_BODY_CHANNEL_CAPACITY);
        if let Some(stream) = contents {
            stream.pipe(&mut access, BodyStreamConsumer::new(body_tx.chunk_sender()))?;
        }
        if let Some(trailers_tx) = body_tx.take_trailers_sender() {
            trailers.pipe(&mut access, TrailersFutureConsumer::new(trailers_tx))?;
        }
        // Drop the extra chunk_sender held inside body_tx so EOF propagates once the stream ends.
        drop(body_tx);

        let (tx_result_tx, tx_result_rx) = oneshot::channel();
        let req_res = Arc::new(RequestResource {
            inner: Mutex::new(RequestInner {
                method: HttpMethod::Get,
                scheme: None,
                authority: None,
                path_with_query: None,
                headers,
                options,
                body: Some(body),
                tx_result: Some(tx_result_tx),
            }),
        });
        let id = access.get().0.handles().add(req_res)?;
        let tx_future = FutureReader::new(&mut access, async move {
            wasmtime::error::Ok(tx_result_rx.await.unwrap_or(Ok(())))
        })?;
        Ok((Resource::new_own(id.raw()), tx_future))
    }

    fn consume_body(
        mut access: Access<'_, WasmProcess, Self>,
        this: Resource<RequestResource>,
        res: FutureReader<Result<(), ErrorCode>>,
    ) -> wasmtime::Result<(
        StreamReader<u8>,
        FutureReader<Result<Option<Resource<FieldsResource>>, ErrorCode>>,
    )> {
        let req = access.get().take_request(this)?;
        let (body, tx_result) = {
            let mut guard = req.inner.lock().unwrap_or_else(|p| p.into_inner());
            (
                guard.body.take().unwrap_or_else(HttpBody::empty),
                guard.tx_result.take(),
            )
        };
        res.pipe(&mut access, TxResultConsumer::new(tx_result))?;
        let (stream_prod, trailers_prod) = split_body(body);
        let stream = StreamReader::new(&mut access, stream_prod)?;
        let trailers = FutureReader::new(&mut access, trailers_prod)?;
        Ok((stream, trailers))
    }
}

impl types::HostResponse for HttpView<'_> {
    fn get_status_code(&mut self, self_: Resource<ResponseResource>) -> wasmtime::Result<u16> {
        let resp = self.response(&self_)?;
        Ok(resp.inner.lock().unwrap_or_else(|p| p.into_inner()).status)
    }

    fn set_status_code(
        &mut self,
        self_: Resource<ResponseResource>,
        status_code: u16,
    ) -> wasmtime::Result<Result<(), ()>> {
        if !is_valid_status_code(status_code) {
            return Ok(Err(()));
        }
        let resp = self.response(&self_)?;
        resp.inner.lock().unwrap_or_else(|p| p.into_inner()).status = status_code;
        Ok(Ok(()))
    }

    fn get_headers(
        &mut self,
        self_: Resource<ResponseResource>,
    ) -> wasmtime::Result<Resource<FieldsResource>> {
        let resp = self.response(&self_)?;
        let headers = resp
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .headers
            .clone()
            .into_immutable();
        let id = self
            .0
            .handles()
            .add(Arc::new(FieldsResource::new(headers)))?;
        Ok(Resource::new_own(id.raw()))
    }

    fn drop(&mut self, rep: Resource<ResponseResource>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}

impl types::HostResponseWithStore<WasmProcess> for HttpHost {
    fn new(
        mut access: Access<'_, WasmProcess, Self>,
        headers: Resource<FieldsResource>,
        contents: Option<StreamReader<u8>>,
        trailers: FutureReader<Result<Option<Resource<FieldsResource>>, ErrorCode>>,
    ) -> wasmtime::Result<(
        Resource<ResponseResource>,
        FutureReader<Result<(), ErrorCode>>,
    )> {
        let headers = access.get().take_fields(headers)?.into_immutable();
        let (mut body_tx, body) = HttpBody::channel(DEFAULT_BODY_CHANNEL_CAPACITY);
        if let Some(stream) = contents {
            stream.pipe(&mut access, BodyStreamConsumer::new(body_tx.chunk_sender()))?;
        }
        if let Some(trailers_tx) = body_tx.take_trailers_sender() {
            trailers.pipe(&mut access, TrailersFutureConsumer::new(trailers_tx))?;
        }
        drop(body_tx);

        let (tx_result_tx, tx_result_rx) = oneshot::channel();
        let resp_res = Arc::new(ResponseResource {
            inner: Mutex::new(ResponseInner {
                status: 200,
                headers,
                body: Some(body),
                tx_result: Some(tx_result_tx),
            }),
        });
        let id = access.get().0.handles().add(resp_res)?;
        let tx_future = FutureReader::new(&mut access, async move {
            wasmtime::error::Ok(tx_result_rx.await.unwrap_or(Ok(())))
        })?;
        Ok((Resource::new_own(id.raw()), tx_future))
    }

    fn consume_body(
        mut access: Access<'_, WasmProcess, Self>,
        this: Resource<ResponseResource>,
        res: FutureReader<Result<(), ErrorCode>>,
    ) -> wasmtime::Result<(
        StreamReader<u8>,
        FutureReader<Result<Option<Resource<FieldsResource>>, ErrorCode>>,
    )> {
        let resp = access.get().take_response(this)?;
        let (body, tx_result) = {
            let mut guard = resp.inner.lock().unwrap_or_else(|p| p.into_inner());
            (
                guard.body.take().unwrap_or_else(HttpBody::empty),
                guard.tx_result.take(),
            )
        };
        res.pipe(&mut access, TxResultConsumer::new(tx_result))?;
        let (stream_prod, trailers_prod) = split_body(body);
        let stream = StreamReader::new(&mut access, stream_prod)?;
        let trailers = FutureReader::new(&mut access, trailers_prod)?;
        Ok((stream, trailers))
    }
}

impl client::Host for HttpView<'_> {}

impl client::HostWithStore<WasmProcess> for HttpHost {
    async fn send(
        accessor: &Accessor<WasmProcess, Self>,
        request: Resource<RequestResource>,
    ) -> wasmtime::Result<Result<Resource<ResponseResource>, ErrorCode>> {
        let (cap, req_res) = accessor.with(|mut access| -> wasmtime::Result<_> {
            let view = access.get();
            let cap = view.http_capability();
            let req = view.take_request(request)?;
            Ok((cap, req))
        })?;

        let (http_req, tx_result) = {
            let mut guard = req_res.inner.lock().unwrap_or_else(|p| p.into_inner());
            let http_req = HttpRequest {
                method: guard.method.clone(),
                scheme: guard.scheme.clone(),
                authority: guard.authority.clone(),
                path_with_query: guard.path_with_query.clone(),
                headers: guard.headers.clone(),
                options: guard.options.clone().unwrap_or_default(),
                body: guard.body.take().unwrap_or_else(HttpBody::empty),
            };
            (http_req, guard.tx_result.take())
        };

        let Some(handle) = cap else {
            if let Some(tx) = tx_result {
                let _ = tx.send(Err(ErrorCode::HttpRequestDenied));
            }
            return Ok(Err(ErrorCode::HttpRequestDenied));
        };

        match handle.send(http_req).await {
            Ok(resp) => {
                if let Some(tx) = tx_result {
                    let _ = tx.send(Ok(()));
                }
                let id = accessor.with(|mut access| {
                    access
                        .get()
                        .0
                        .handles()
                        .add(Arc::new(ResponseResource::from_host(resp)))
                })?;
                Ok(Ok(Resource::new_own(id.raw())))
            }
            Err(err) => {
                let code = to_wit_error_code(err);
                if let Some(tx) = tx_result {
                    let _ = tx.send(Err(code.clone()));
                }
                Ok(Err(code))
            }
        }
    }
}

/// Registers `wasi:http/types@0.3.0` and `wasi:http/client@0.3.0` on a WaOS Wasmtime linker.
pub struct HttpBridge;

impl Interface for HttpBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        types::add_to_linker::<_, HttpHost>(linker, |p| HttpView(p.process_mut()))?;
        client::add_to_linker::<_, HttpHost>(linker, |p| HttpView(p.process_mut()))?;
        Ok(())
    }
}
