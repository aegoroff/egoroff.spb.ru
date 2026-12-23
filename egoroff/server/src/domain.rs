use std::{collections::HashSet, sync::Arc};

use futures::lock::Mutex;
use kernel::{
    blog::Blog,
    domain::{ApiResult, PostsRequest, User},
    downloads::Downloads,
    graph::SiteGraph,
    users::Users,
};
use oauth2::CsrfToken;

use crate::file_store::FileStore;
use crate::handlers::search::SearchService;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub type Cache = Arc<Mutex<HashSet<String>>>;

/// Represents a URI, which is a string representing a Uniform Resource Identifier.
#[derive(Deserialize)]
pub struct Uri {
    /// The actual URI value.
    pub uri: String,
}

/// Represents the result of an operation. It holds a reference to a string result.
#[derive(Deserialize, Serialize, Default)]
pub struct OperationResult<'a> {
    /// The result of the operation as a string reference.
    pub result: &'a str,
}

#[derive(Deserialize)]
pub struct PageQuery {
    pub page: Option<i32>,
}

/// Represents a request for a blog.
#[derive(Deserialize, Serialize, Default)]
pub struct BlogRequest {
    /// The tag associated with the blog request (optional).
    pub tag: Option<String>,
    pub year: Option<i32>,
    pub month: Option<i32>,
}

impl BlogRequest {
    pub(crate) fn normalize(mut self) -> Option<Self> {
        self.tag = self.tag.filter(|tag| !tag.is_empty());
        if self.tag.is_some() {
            self.year = None;
            self.month = None;
        } else if self.month.is_some_and(|month| !(1..=12).contains(&month))
            || ((self.year.is_some() || self.month.is_some())
                && self.posts_request(1).as_query_period().is_none())
        {
            return None;
        }
        Some(self)
    }

    pub(crate) fn posts_request(&self, page: i32) -> PostsRequest {
        PostsRequest {
            page: Some(page),
            tag: self.tag.clone(),
            year: self.year,
            month: self.month,
            ..Default::default()
        }
    }

    pub(crate) fn page_url(&self, page: i32) -> String {
        let path = if page == 1 {
            "/blog/".to_owned()
        } else {
            format!("/blog/page/{page}/")
        };
        if let Some(tag) = &self.tag {
            format!("{path}{}", Self::tag_query(tag))
        } else if let Some(year) = self.year {
            self.month.map_or_else(
                || format!("{path}?year={year}"),
                |month| format!("{path}?year={year}&month={month}"),
            )
        } else {
            path
        }
    }

    pub(crate) fn tag_query(tag: &str) -> String {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("tag", tag)
            .finish();
        format!("?{query}")
    }
}

/// Represents navigation data in the application.
#[derive(Serialize, Default)]
pub struct Navigation<'a> {
    /// A list of site sections (optional).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<NavigationSection<'a>>>,

    /// A list of breadcrumbs (optional).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breadcrumbs: Option<Vec<NavigationSection<'a>>>,
}

/// Site section as shown in navigation, borrowed from the site map.
#[derive(Serialize)]
pub struct NavigationSection<'a> {
    pub id: &'a str,
    pub icon: &'a str,
    pub title: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub descr: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
}

/// Represents the context of a page in the application.
pub struct PageContext<'a> {
    /// Apache documents from `apache/config.json`, read once at startup.
    pub apache_docs: Vec<Apache>,
    /// Posts: listing, reading, archive and editing.
    pub blog: Blog,
    /// Download folders and file titles.
    pub downloads: Downloads,
    /// Signed-in users.
    pub users: Users,
    /// The site graph instance.
    pub site_graph: Arc<SiteGraph<'a>>,
    /// Dedicated read-only search connection.
    pub search: SearchService,
    /// The external file store.
    pub file_store: FileStore,
    /// Shared HTTP client for outgoing requests; it pools connections.
    pub http_client: reqwest::Client,
    /// The certificates path.
    pub certs_path: String,
    /// The cache instance.
    pub cache: Cache,
}

/// Represents Apache-related data in the application.
#[derive(Serialize, Deserialize, Default)]
pub struct Apache {
    /// The ID of the Apache instance.
    pub id: String,
    /// The stylesheet URL.
    pub stylesheet: String,
    /// The title of the page.
    pub title: String,
    /// The description of the page.
    pub description: String,
    /// The keywords for the page.
    pub keywords: String,
    /// The document body typographed for HTML; `None` if the document has no template.
    #[serde(skip)]
    pub content: Option<String>,
}

/// Represents a collection of posts or pages in the application.
#[derive(Serialize, Default)]
pub struct Poster<T> {
    /// A list of posts or pages.
    pub posts: Vec<T>,
    /// A list of page numbers.
    pub pages: Vec<i32>,
    /// Whether there are multiple pages.
    pub has_pages: bool,
    /// Whether there is a previous page.
    pub has_prev: bool,
    /// Whether there is a next page.
    pub has_next: bool,
    /// The current page number.
    pub page: i32,
    /// The previous page number.
    pub prev_page: i32,
    /// The next page number.
    pub next_page: i32,
}

/// Represents an error in the application.
#[derive(Deserialize, Serialize, Default)]
pub struct Error {
    /// The error code.
    pub code: String,
    /// The error name.
    pub name: String,
}

/// Represents an authentication request in the application.
#[derive(Debug, Deserialize)]
pub struct AuthRequest {
    /// The authorization code.
    pub code: String,
    /// The CSRF token for the request.
    pub state: CsrfToken,
}

/// Represents an authorized user in the application.
#[derive(Debug, Deserialize, Serialize, Default)]
pub struct AuthorizedUser {
    /// The login or name of the user.
    #[serde(rename = "loginOrName")]
    pub login_or_name: String,
    /// Whether the user is authenticated.
    pub authenticated: bool,
    /// Whether the user has admin privileges.
    pub admin: bool,
    /// The provider of the user's account.
    pub provider: String,
}

/// Represents the profile fields a user is allowed to change about themselves.
///
/// Everything else about the stored user is taken from the authenticated
/// session, so a request cannot alter identity or privileges.
#[derive(Debug, Deserialize, Serialize, Default)]
pub struct UserInfoUpdate {
    /// The display name of the user.
    pub name: String,
    /// The email address associated with the user.
    pub email: String,
    /// The URL of the user's avatar image.
    #[serde(rename = "avatarUrl")]
    pub avatar_url: String,
}

impl UserInfoUpdate {
    /// Builds the user to store from this request and the authenticated user.
    #[must_use]
    pub fn into_user(self, current: &User) -> User {
        User {
            name: self.name,
            email: self.email,
            avatar_url: self.avatar_url,
            ..current.clone()
        }
    }
}

/// Represents a container for files in the application.
#[derive(Serialize, Default, ToSchema)]
pub struct FilesContainer {
    /// The title of the file collection.
    #[serde(rename(serialize = "Title"))]
    #[schema(rename = "Title")]
    pub title: String,
    /// A list of downloadable files.
    #[serde(rename(serialize = "Files"))]
    #[schema(rename = "Files")]
    pub files: Vec<Downloadable>,
}

/// Represents a downloadable file in the application.
#[derive(Serialize, Default, ToSchema)]
pub struct Downloadable {
    /// The title of the file.
    #[serde(rename(serialize = "Title"))]
    #[schema(rename = "Title")]
    pub title: String,
    /// The path to the file.
    #[serde(rename(serialize = "Path"))]
    #[schema(rename = "Path")]
    pub path: String,
    /// The filename of the downloadable file.
    #[serde(rename(serialize = "FileName"))]
    #[schema(rename = "FileName")]
    pub filename: String,
    /// The Blake3 hash of the file.
    #[serde(rename(serialize = "Blake3Hash"))]
    #[schema(rename = "Blake3Hash")]
    pub blake3_hash: String,
    /// The size of the downloadable file in bytes.
    #[serde(rename(serialize = "Size"))]
    #[schema(rename = "Size")]
    pub size: u64,
}

impl<T> Poster<T> {
    pub fn new(api: ApiResult<T>, page: i32) -> Self {
        let pages_count = api.pages;
        let prev_page = if page == 1 { 1 } else { page - 1 };
        let next_page = if page == pages_count {
            pages_count
        } else {
            page + 1
        };
        let pages: Vec<i32> = (1..=pages_count).collect();
        Self {
            posts: api.result,
            pages,
            has_pages: pages_count > 1,
            has_prev: page > 1,
            has_next: page < pages_count,
            page,
            prev_page,
            next_page,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use chrono::{TimeZone, Utc};
    use kernel::domain::SmallPost;
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("/", None)]
    #[case("/?page=2", Some(2))]
    #[case("/?page=3&year=ignored", Some(3))]
    fn page_query_reads_only_page(
        #[case] url: &str,
        #[case] expected: Option<i32>,
    ) -> anyhow::Result<()> {
        // Arrange
        let uri = url.parse()?;

        // Act
        let axum::extract::Query(query) = axum::extract::Query::<PageQuery>::try_from_uri(&uri)?;

        // Assert
        assert_eq!(expected, query.page);
        Ok(())
    }

    fn authenticated_user() -> User {
        User {
            created: Utc.with_ymd_and_hms(2020, 3, 1, 10, 0, 0).unwrap(),
            email: String::from("old@example.com"),
            name: String::from("Old Name"),
            login: String::from("egoroff"),
            avatar_url: String::from("https://example.com/old.png"),
            federated_id: String::from("federated-id"),
            admin: true,
            verified: true,
            provider: String::from("github"),
        }
    }

    #[test]
    fn authorized_user_serializes_login_in_camel_case() {
        // arrange
        let user = AuthorizedUser {
            login_or_name: String::from("egoroff"),
            authenticated: true,
            admin: true,
            provider: String::from("github"),
        };

        // act
        let json = serde_json::to_string(&user).unwrap();

        // assert
        assert!(json.contains(r#""loginOrName":"egoroff""#));
        assert!(!json.contains("login_or_name"));
    }

    #[test]
    fn into_user_takes_editable_fields_from_request() {
        // arrange
        let current = authenticated_user();
        let update = UserInfoUpdate {
            name: String::from("New Name"),
            email: String::from("new@example.com"),
            avatar_url: String::from("https://example.com/new.png"),
        };

        // act
        let user = update.into_user(&current);

        // assert
        assert_eq!(user.name, "New Name");
        assert_eq!(user.email, "new@example.com");
        assert_eq!(user.avatar_url, "https://example.com/new.png");
    }

    #[rstest]
    #[case(true, true)]
    #[case(false, false)]
    #[case(true, false)]
    #[case(false, true)]
    fn into_user_keeps_identity_and_privileges_from_session(
        #[case] admin: bool,
        #[case] verified: bool,
    ) {
        // arrange
        let current = User {
            admin,
            verified,
            ..authenticated_user()
        };
        let update = UserInfoUpdate {
            name: String::from("New Name"),
            email: String::from("new@example.com"),
            avatar_url: String::from("https://example.com/new.png"),
        };

        // act
        let user = update.into_user(&current);

        // assert
        assert_eq!(user.admin, admin);
        assert_eq!(user.verified, verified);
        assert_eq!(user.login, "egoroff");
        assert_eq!(user.federated_id, "federated-id");
        assert_eq!(user.provider, "github");
        assert_eq!(user.created, current.created);
    }

    #[test]
    fn user_info_update_drops_fields_it_does_not_own() {
        // arrange
        let body = r#"{"name":"New Name","email":"new@example.com","avatarUrl":"https://example.com/new.png","admin":true,"verified":true,"username":"root","provider":"google","federated_id":"other"}"#;
        let current = authenticated_user();

        // act
        let update: UserInfoUpdate = serde_json::from_str(body).unwrap();
        let user = update.into_user(&current);

        // assert
        assert_eq!(user.avatar_url, "https://example.com/new.png");
        assert_eq!(user.login, "egoroff");
        assert_eq!(user.federated_id, "federated-id");
        assert_eq!(user.provider, "github");
    }

    #[test]
    fn poster_new_with_pages_first_page() {
        // arrange
        let api_result = ApiResult::<SmallPost> {
            result: vec![],
            pages: 2,
            page: 1,
            count: 40,
            status: "",
        };
        let page = 1;

        // act
        let poster = Poster::new(api_result, page);

        // assert
        assert!(poster.has_pages);
        assert!(poster.has_next);
        assert!(!poster.has_prev);
        assert_eq!(poster.pages, vec![1, 2]);
        assert_eq!(poster.prev_page, 1);
        assert_eq!(poster.next_page, 2);
    }

    #[test]
    fn poster_new_with_pages_last_page() {
        // arrange
        let api_result = ApiResult::<SmallPost> {
            result: vec![],
            pages: 2,
            page: 1,
            count: 40,
            status: "",
        };
        let page = 2;

        // act
        let poster = Poster::new(api_result, page);

        // assert
        assert!(poster.has_pages);
        assert!(!poster.has_next);
        assert!(poster.has_prev);
        assert_eq!(poster.pages, vec![1, 2]);
        assert_eq!(poster.prev_page, 1);
        assert_eq!(poster.next_page, 2);
    }

    #[test]
    fn poster_new_with_pages_middle_page() {
        // arrange
        let api_result = ApiResult::<SmallPost> {
            result: vec![],
            pages: 3,
            page: 1,
            count: 60,
            status: "",
        };
        let page = 2;

        // act
        let poster = Poster::new(api_result, page);

        // assert
        assert!(poster.has_pages);
        assert!(poster.has_next);
        assert!(poster.has_prev);
        assert_eq!(poster.pages, vec![1, 2, 3]);
        assert_eq!(poster.prev_page, 1);
        assert_eq!(poster.next_page, 3);
    }

    #[test]
    fn poster_new_without_pages() {
        // arrange
        let api_result = ApiResult::<SmallPost> {
            result: vec![],
            pages: 1,
            page: 1,
            count: 20,
            status: "",
        };
        let page = 1;

        // act
        let poster = Poster::new(api_result, page);

        // assert
        assert!(!poster.has_pages);
        assert!(!poster.has_next);
        assert!(!poster.has_prev);
        assert_eq!(poster.pages, vec![1]);
        assert_eq!(poster.prev_page, 1);
        assert_eq!(poster.next_page, 1);
    }

    #[rstest]
    #[case("", 1, Some("/blog/"))]
    #[case("tag=", 2, Some("/blog/page/2/"))]
    #[case("tag=rust", 1, Some("/blog/?tag=rust"))]
    #[case("tag=a+b%26c", 2, Some("/blog/page/2/?tag=a+b%26c"))]
    #[case(
        "tag=%22%3E%3Cscript%3E",
        2,
        Some("/blog/page/2/?tag=%22%3E%3Cscript%3E")
    )]
    #[case(
        "tag=%D0%BC%D0%B5%D1%82%D0%BA%D0%B0",
        1,
        Some("/blog/?tag=%D0%BC%D0%B5%D1%82%D0%BA%D0%B0")
    )]
    #[case("year=2024", 1, Some("/blog/?year=2024"))]
    #[case("year=2024&month=2", 2, Some("/blog/page/2/?year=2024&month=2"))]
    #[case("tag=C%2B%2B&year=2024&month=2", 2, Some("/blog/page/2/?tag=C%2B%2B"))]
    #[case("month=2", 1, None)]
    #[case("year=2024&month=13", 1, None)]
    #[case("year=2147483647", 1, None)]
    fn blog_request_preserves_selected_filter_in_pagination(
        #[case] query: &str,
        #[case] page: i32,
        #[case] expected: Option<&str>,
    ) -> anyhow::Result<()> {
        // Arrange
        let uri = format!("/blog/?{query}").parse()?;
        let axum::extract::Query(request) =
            axum::extract::Query::<BlogRequest>::try_from_uri(&uri)?;

        // Act
        let actual = request.normalize().map(|request| request.page_url(page));

        // Assert
        assert_eq!(expected, actual.as_deref());
        Ok(())
    }
}
