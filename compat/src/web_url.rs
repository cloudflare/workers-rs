use worker::*;

pub fn handle(req: Request, segments: &[&str]) -> Result<Response> {
    let url = URL::new(req.url())?;
    let params = url.search_params();
    let body = match segments {
        ["request"] => format!("pathname={}\nsearch={}", url.pathname(), url.search()),
        ["parts"] => {
            let url = URL::new("https://example.com:8443/a/b?x=1#frag")?;
            format!(
                "host={}\npathname={}\nsearch={}\nhash={}",
                url.host(),
                url.pathname(),
                url.search(),
                url.hash()
            )
        }
        ["size"] => params.size().to_string(),
        ["entries"] => (&params)
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("\n"),
        ["get-all"] => params.get_all("tag")?.join(","),
        ["sort"] => {
            params.append("added", "by worker")?;
            params.sort()?;
            params.try_to_string()?
        }
        ["relative"] => {
            let base = URL::new("https://example.com/dir/page")?;
            let next = URL::new_with_str_and_url("../next?page=2", &base)?;
            next.search_params().append("from", base.pathname())?;
            next.set_hash("top");
            next.href()
        }
        ["invalid"] => match URL::new("not a url") {
            Err(e) => e.to_string(),
            Ok(url) => url.href(),
        },
        ["parse"] => URL::parse("not a url")?.map_or("null".to_owned(), |url| url.href()),
        ["can-parse"] => format!(
            "{} {}",
            URL::can_parse("https://example.com/")?,
            URL::can_parse("not a url")?
        ),
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
