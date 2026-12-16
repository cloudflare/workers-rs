use std::cell::Cell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;

use js_sys::{Function, JsOption, Promise, Undefined};
use worker::*;

type Handler<T> = Function<fn(T) -> JsOption<Promise<Undefined>>>;

fn on_element(
    handler: impl FnMut(Element) -> Result<()> + 'static,
) -> HTMLRewriterElementContentHandlers {
    let mut handler = AssertUnwindSafe(handler);
    let handler: Handler<Element> = Function::from_fn(move |element: Element| {
        (*handler)(element).expect("the element handler failed");
        JsOption::new()
    });
    HTMLRewriterElementContentHandlers::builder()
        .element(&handler)
        .build()
}

fn on_text(
    handler: impl FnMut(Text) -> Result<()> + 'static,
) -> HTMLRewriterElementContentHandlers {
    let mut handler = AssertUnwindSafe(handler);
    let handler: Handler<Text> = Function::from_fn(move |text: Text| {
        (*handler)(text).expect("the text handler failed");
        JsOption::new()
    });
    HTMLRewriterElementContentHandlers::builder()
        .text(&handler)
        .build()
}

/// `html` through the rewriter, read to its end.
async fn rewritten(html: &str, rewriter: HTMLRewriter) -> Result<String> {
    rewriter
        .transform(&Response::new_with_str(html)?)?
        .text()
        .await
}

pub async fn handle(segments: &[&str]) -> Result<Response> {
    let rewriter = HTMLRewriter::new()?;
    let body = match segments {
        ["set-attribute"] => {
            let links = Rc::new(Cell::new(0));
            let handlers = {
                let links = links.clone();
                on_element(move |element| {
                    links.set(links.get() + 1);
                    element.set_attribute("data-n", links.get().to_string())?;
                    Ok(())
                })
            };
            let html = rewritten(
                r#"<a href="/x">x</a><a href="/y">y</a>"#,
                rewriter.on("a", &handlers)?,
            )
            .await?;
            format!("{html}\nlinks={}", links.get())
        }
        ["get-attribute"] => {
            let handlers = on_element(|element| {
                if let Some(href) = element.get_attribute("href")? {
                    element.set_attribute("href", format!("https://example.com{href}"))?;
                }
                Ok(())
            });
            rewritten(
                r#"<a href="/echo">echo</a><a href="/url">url</a>"#,
                rewriter.on("a", &handlers)?,
            )
            .await?
        }
        ["text"] => {
            let handlers = on_text(|text| {
                if !text.last_in_text_node() {
                    text.replace(text.text().to_uppercase())?;
                }
                Ok(())
            });
            rewritten("<h1>tour</h1>", rewriter.on("h1", &handlers)?).await?
        }
        ["append"] => {
            let handlers = on_element(|element| {
                element.append(" of the rewriter")?;
                element.set_attribute("class", element.tag_name())?;
                Ok(())
            });
            rewritten("<h1>Tour</h1>", rewriter.on("h1", &handlers)?).await?
        }
        ["chain"] => {
            let links = on_element(|element| {
                element.set_attribute("data-n", "1")?;
                Ok(())
            });
            let headings = on_element(|element| {
                element.set_attribute("class", "h1")?;
                Ok(())
            });
            rewritten(
                r#"<h1>tour</h1><a href="/x">x</a>"#,
                rewriter.on("a", &links)?.on("h1", &headings)?,
            )
            .await?
        }
        _ => return Response::builder().error("Not Found", 404),
    };
    Response::builder().ok(body)
}
