use askama::Template;
use axum::http::{self, StatusCode};
use axum::response::{IntoResponse, Response};
use kernel::domain::{Post, SmallPost};

use crate::domain::{Apache, BlogRequest, Error, Poster};

fn text_html_respose<T: Template>(t: T) -> Response {
    match t.render() {
        Ok(body) => {
            let headers = [
                (
                    http::header::CONTENT_TYPE,
                    http::HeaderValue::from_static("text/html"),
                ),
                (
                    http::header::X_XSS_PROTECTION,
                    http::HeaderValue::from_static("1; mode=block"),
                ),
                (
                    http::header::X_CONTENT_TYPE_OPTIONS,
                    http::HeaderValue::from_static("nosniff"),
                ),
                (
                    http::header::X_FRAME_OPTIONS,
                    http::HeaderValue::from_static("sameorigin"),
                ),
                (
                    http::header::CONTENT_SECURITY_POLICY,
                    http::HeaderValue::from_static(
                        "default-src 'none'; script-src 'self'; frame-ancestors 'self'; connect-src 'self'; img-src 'self' data: *.ggpht.com avatars.githubusercontent.com *.googleusercontent.com i.imgur.com; style-src 'self' 'unsafe-inline'; font-src 'self';",
                    ),
                ),
                (
                    http::header::REFERRER_POLICY,
                    http::HeaderValue::from_static("strict-origin-when-cross-origin"),
                ),
            ];

            (headers, body).into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Template, Default)]
#[template(path = "error.html")]
pub struct ErrorPage<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub error: Error,
    pub year: u32,
}

impl IntoResponse for ErrorPage<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template, Default)]
#[template(path = "welcome.html")]
pub struct Index<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub posts: Vec<SmallPost>,
    pub apache_docs: &'a [Apache],
    pub year: u32,
}

impl IntoResponse for Index<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template)]
#[template(path = "search.html")]
pub struct Search<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub year: u32,
}

impl IntoResponse for Search<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template)]
#[template(path = "portfolio/apache.html")]
pub struct ApacheDocument<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub content: &'a str,
    pub year: u32,
}

impl IntoResponse for ApacheDocument<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template)]
#[template(path = "portfolio/index.html")]
pub struct Portfolio<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub apache_docs: &'a [Apache],
    pub year: u32,
}

impl IntoResponse for Portfolio<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template)]
#[template(path = "blog/index.html")]
pub struct BlogIndex<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub poster: &'a Poster<SmallPost>,
    pub request: &'a BlogRequest,
    pub subtitle: &'a str,
    pub year: u32,
}

impl IntoResponse for BlogIndex<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template)]
#[template(path = "blog/post.html")]
pub struct BlogPost<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub main_post: &'a Post,
    pub content: &'a str,
    pub year: u32,
}

impl IntoResponse for BlogPost<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template, Default)]
#[template(path = "signin.html")]
pub struct Signin<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub google_signin_url: &'a str,
    pub github_signin_url: &'a str,
    pub yandex_signin_url: &'a str,
    pub year: u32,
}

impl IntoResponse for Signin<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template, Default)]
#[template(path = "profile.html")]
pub struct Profile<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub year: u32,
}

impl IntoResponse for Profile<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[derive(Template, Default)]
#[template(path = "admin.html")]
pub struct Admin<'a> {
    pub html_class: &'a str,
    pub title: &'a str,
    pub title_path: &'a str,
    pub keywords: &'a str,
    pub meta_description: &'a str,
    pub year: u32,
}

impl IntoResponse for Admin<'_> {
    fn into_response(self) -> axum::response::Response {
        text_html_respose(self)
    }
}

#[cfg(test)]
mod tests {
    use super::{BlogIndex, BlogPost, BlogRequest, Index, Post, Poster, SmallPost, Template};
    use anyhow::Context;
    use axum::{extract::Query, http::header, response::IntoResponse};
    use rstest::rstest;

    #[test]
    fn compact_index_preserves_post_summaries() -> anyhow::Result<()> {
        // Arrange
        let summary = "<p>текст <em>раз</em> <em>два</em></p>";
        let template = Index {
            html_class: "welcome",
            title: "egoroff.spb.ru",
            keywords: "web, blog",
            meta_description: "Блог о программировании",
            posts: (1..=5)
                .map(|id| SmallPost {
                    id,
                    title: format!("Запись {id}"),
                    short_text: summary.to_owned(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };

        // Act
        let html = template.render()?;

        // Assert
        assert_eq!(html.matches(summary).count(), 5);
        assert!(html.contains("egoroff.spb.ru <small>"));
        assert!(!html.contains("\n\n"));
        assert!(!html.contains("\n  "));
        Ok(())
    }

    #[test]
    fn blog_post_preserves_content_and_tag_spacing() -> anyhow::Result<()> {
        // Arrange
        let content = "<pre><code>fn main() {\n\n    run();\n}</code></pre>";
        let post = Post {
            tags: vec!["Rust".to_owned(), "Web".to_owned()],
            ..Default::default()
        };
        let template = BlogPost {
            html_class: "blog",
            title: "Rust",
            title_path: "Blog",
            keywords: "",
            meta_description: "",
            main_post: &post,
            content,
            year: 2026,
        };

        // Act
        let html = template.render()?;

        // Assert
        assert!(html.contains(content));
        assert!(html.contains(">Rust</a> <a "));
        assert!(html.contains("<title>Rust | Blog</title>"));
        Ok(())
    }

    #[test]
    fn html_response_allows_local_fonts_and_styles() -> anyhow::Result<()> {
        // Arrange and act
        let response = Index::default().into_response();
        let csp = response
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .context("Missing Content-Security-Policy header")?
            .to_str()?;

        // Assert
        for (name, expected) in [
            ("style-src", "style-src 'self' 'unsafe-inline'"),
            ("font-src", "font-src 'self'"),
        ] {
            let directives: Vec<_> = csp
                .split(';')
                .map(str::trim)
                .filter(|directive| directive.split_whitespace().next() == Some(name))
                .collect();
            assert_eq!(directives, [expected]);
        }
        Ok(())
    }

    #[rstest]
    #[case("", 1, "index")]
    #[case("", 2, "index")]
    #[case("tag=", 1, "index")]
    #[case("tag=yandex", 1, "noindex")]
    #[case("tag=yandex", 2, "noindex")]
    #[case("year=2023", 1, "noindex")]
    #[case("year=2023&month=2", 2, "noindex")]
    fn blog_index_robots(
        #[case] query: &str,
        #[case] page: i32,
        #[case] expected: &str,
    ) -> anyhow::Result<()> {
        // Arrange
        let uri = format!("/blog/?{query}").parse()?;
        let Query(request) = Query::<BlogRequest>::try_from_uri(&uri)?;
        let request = request
            .normalize()
            .ok_or_else(|| anyhow::anyhow!("Invalid filter"))?;
        let template = BlogIndex {
            html_class: "blog",
            title: "Blog",
            title_path: "",
            keywords: "",
            meta_description: "",
            poster: &Poster {
                page,
                ..Default::default()
            },
            request: &request,
            subtitle: "",
            year: 2023,
        };

        // Act
        let html = template.render()?;

        // Assert
        assert_eq!(html.matches(r#"<meta name="robots""#).count(), 1);
        assert!(html.contains(&format!(
            r#"<meta name="robots" content="{expected}, follow""#
        )));
        assert!(html.contains(r#"id="blogNavigation" data-nosnippet"#));
        Ok(())
    }
}
