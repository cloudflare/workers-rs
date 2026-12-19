use super::SomeSharedData;
use crate::Env;
use uuid::Uuid;
use wasm_bindgen::Nullable;
use worker::*;

pub async fn handle_analytics_event(
    req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let dataset = env.http_analytics();

    let request_id = Uuid::new_v4();
    let point = AnalyticsEngineDataPoint::builder()
        .indexes(&[Nullable::Value(AnalyticsEngineDataPointIndexes::String(
            "index1".to_owned(),
        ))])
        .blobs(&[
            Nullable::Value(AnalyticsEngineDataPointBlobs::String(req.method())),
            Nullable::Value(AnalyticsEngineDataPointBlobs::ArrayBuffer(
                js_sys::ArrayBuffer::from(&request_id.as_bytes()[..]),
            )),
        ])
        .doubles(&[200.0])
        .build();
    dataset.write_data_point_with_event(&point)?;

    dataset.write_data_point_with_event(
        &AnalyticsEngineDataPoint::builder()
            .indexes(&[Nullable::Value(AnalyticsEngineDataPointIndexes::String(
                "index1".to_owned(),
            ))])
            .blobs(&[
                Nullable::Value(AnalyticsEngineDataPointBlobs::String(req.method())),
                Nullable::Value(AnalyticsEngineDataPointBlobs::String(req.method())),
            ])
            .doubles(&[200.0])
            .build(),
    )?;

    Response::builder().ok("Events sent")
}
