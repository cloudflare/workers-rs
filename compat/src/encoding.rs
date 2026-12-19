use worker::*;

pub fn handle(segments: &[&str]) -> Result<Response> {
    let body = match segments {
        ["encode"] => hex::encode(TextEncoder::new()?.encode_with_input("héllo")?.to_vec()),
        ["decode"] => {
            TextDecoder::new()?.decode_with_input(&[0x68, 0xc3, 0xa9, 0x6c, 0x6c, 0x6f][..])?
        }
        ["btoa"] => btoa("hello")?,
        ["atob"] => atob("aGVsbG8=")?,
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
