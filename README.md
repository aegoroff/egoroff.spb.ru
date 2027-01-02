[![](https://tokei.rs/b1/github/aegoroff/egoroff.spb.ru?category=code)](https://github.com/XAMPPRocky/tokei)

# egoroff.spb.ru

Personal website and blog platform built with Rust backend and Vue.js frontend.

## Overview

This is the source code for [egoroff.spb.ru](https://egoroff.spb.ru), a personal website that includes:
- Blog with posts and announcements
- Portfolio section
- Apache documentation viewer
- Admin interface for content management
- Search functionality
- IndieWeb support (Micropub)

## Architecture

The project consists of several components:

### Backend (Rust)
- **egoroff**: Main CLI application with server command
- **kernel**: Core business logic and data models
- **server**: HTTP server with REST API and template rendering

### Frontend (Vue.js)
- **ui**: Vue 3 application with TypeScript
- Modern UI with Bootstrap and FontAwesome icons
- Admin interface for content management
- Responsive design

### Documentation
- **apache**: Apache documentation in XML format with XSLT stylesheets
- **templates**: Template files for various content types

## Technologies

### Backend
- **Rust** with Tokio async runtime
- **SQLite** for data storage
- **Askama** for template rendering
- **Tower** for HTTP middleware
- **Serde** for serialization

### Frontend
- **Vue.js 3** with TypeScript 7
- **Bootstrap 5** for styling
- **FontAwesome** for icons
- **Axios** for HTTP requests
- **Vue Router** for admin navigation
- **Vite** for bundling and generating the asset manifest

### DevOps
- **Docker** for containerization
- **XSLT** for generating Apache documentation
- **Bun** for frontend dependencies, scripts and tests

## Prerequisites

- Rust (latest stable, with Clippy and rustfmt for checks)
- `lld` for linking on x86_64 Linux
- `just` for the repository's task recipes
- [Bun](https://bun.sh/) (frontend package manager and build)
- `xsltproc` and `jq` for generating Apache documentation
- Docker (optional)

## Building

Production assets are embedded into the Rust binary via `rust-embed`, so **build the frontend first** — it writes CSS/JS to `static/dist/`, which the server crate picks up at compile time.

### Local Development

1. **Build the frontend:**
   ```bash
   cd ui
   bun install          # first time or after dependency changes
   bun run build        # production → ../static/dist/
   ```

   For a faster development build with source maps, use
   ```bash
   bun run devbuild     # development build → ../static/dist/
   ```

   Both builds generate Askama templates with the CSS and JavaScript paths from the Vite manifest. Rebuild and restart the Rust server to see changes to public pages and the admin UI.

   The project uses [typescript-native-bridge](https://github.com/johnsoncodehk/typescript-native-bridge) as `typescript` so `tsc` and `vue-tsc` check the project with TypeScript 7.1.2. The bridge exposes the TypeScript 6 API for Vue and ESLint, so `tsc --version` reports 6.0.3. On Linux the bridge requires glibc 2.35 or later.

   Run `bun run typecheck` to check both projects listed in `ui/tsconfig.json`. The app uses `vue-tsc` with Vite's browser types. The Vite config, scripts and tests use `tsc` with Bun types.

2. **Build Apache documentation** from the repository root.
   ```bash
   just apache
   ```

3. **Build the backend** from the Rust workspace.
   ```bash
   cd egoroff
   cargo build          # debug
   cargo build --release  # production
   ```

### Docker Build

```bash
docker build -t egoroff/egoroff .
```

## Running

### Local Development

1. **Start the server:**
   ```bash
   cd egoroff
   cargo run -- server
   ```

### Docker

```bash
docker run -p 4200:4200 egoroff/egoroff server
```

## Configuration

The application uses environment variables for configuration:

- `EGOROFF_HTTP_PORT`: HTTP port (default: 4200)
- `EGOROFF_DATA_DIR`: Data storage directory
- `EGOROFF_HOME_DIR`: Home directory
- `EGOROFF_STORE_URI`: File store base URI used by the public download listing and download index refresh

## Features

### Blog
- Markdown support for posts
- Tags and categories
- RSS/Atom feeds
- Social sharing

### Portfolio
- Project showcase
- Download section
- Apache documentation viewer

### Admin Interface
- Post management (create, edit, delete)
- Download management
- User management
- Content preview

### IndieWeb Support
- Micropub endpoint for posting
- Microformats markup

### Search

Site search indexes public blog posts, the translated Apache manuals, publicly listed downloads and public landing pages. SQLite FTS5 searches Russian and English text, matches inflected word forms in both languages and returns highlighted snippets as plain-text segments. Apache results can link directly to the relevant section.

`GET /api/v2/search/?q=mod_rewrite&start=1` returns `total`, `page`, `pages`, `elapsed_ms` and `items`. Each item carries `kind`, `url`, `title` and `snippet`, an array of `{text, matched}` segments. Use `start=1,11,21,…` for successive pages of 10. Offsets are 1-based and capped at 10,001. Queries can contain up to 16 terms and 200 characters. Every term must match, except common Russian and English function words, which are ignored unless the query contains nothing else. The endpoint returns 400 for invalid input, 503 while the index is unready or the local reader is busy, and 500 for other search errors.

#### Building and refreshing the index

Run these commands from a build of the application that has the current site assets. Set `EGOROFF_DATA_DIR` to the directory containing `egoroff.db` and `EGOROFF_HOME_DIR` to the directory containing `apache/config.json` and `static/map.json`. Set `EGOROFF_STORE_URI` when indexing downloads from the file store.

```bash
egoroff reindex                        # Build or refresh all sources
egoroff reindex --source static        # Refresh Apache documentation and public pages
egoroff reindex --source bootstrap     # Initialize blog posts and downloads together when needed
egoroff reindex --source downloads     # Refresh the file store inventory
```

Use `--source blog`, `--source apache` or `--source pages` for an individual source. Initial rollout can run `egoroff reindex` once or combine static refresh and bootstrap. Bootstrap exits successfully when both of its sources are already current. Refresh static content from the current release image and refresh downloads when the file store inventory changes. Admin download writes update titles and visibility using the latest indexed inventory.

Static and download refreshes compare their input with the current index through read-only database connections. When the source is unchanged and the index is current, the command exits without writing to SQLite. A changed download inventory is fetched again after the job reserves a generation. A static refresh records the requested generations for Apache and pages before reading release content and can reserve a new generation only if both still match.

Serialize releases that use different images and let each static refresh finish before starting the next release. An unchanged hook exits without a SQLite reservation, so it cannot fence an overlapping refresh from another image.

Production replicas and refresh jobs use the shared `/data/data/egoroff.db` on CephFS with SQLite rollback journaling. Keep all clients on this database path and retain CephFS cross-node file locking. The database and its journal must share a directory.

#### Search state transitions

For each source, compare `requested_generation` with `indexed_generation` to see whether its latest reservation was published. The API is ready when all four sources have a positive `indexed_generation`, every `format_version` matches the running binary, and both pending tables are empty.

| Index transition | Durable state and API behavior |
| --- | --- |
| Initial setup or format change | A source with no committed generation or a different format keeps the API at 503 until a compatible refresh commits. |
| Refresh reserved | The job increments `requested_generation` for the selected sources. If the index was ready, requests continue to use the previous committed snapshot. |
| Refresh published | One transaction checks the reservation and commits the selected sources, their format and their `indexed_generation`. The API reads the new snapshot on subsequent requests. |
| Refresh failed or superseded | The job exits nonzero and keeps the previous committed snapshot. A newer reservation for any selected source invalidates the older job's publication, as does a committed format newer than the job supports. |
| Legacy write needs repair | Database triggers remove affected index rows and record pending public posts or downloads when an older writer cannot repopulate them. Search returns 503 while pending rows remain. |
| Bootstrap or recovery completed | Bootstrap repairs or initializes blog and downloads. Static refresh initializes Apache and pages. Search resumes as soon as every source satisfies the readiness checks. |

`requested_generation > indexed_generation` means a reservation has yet to publish. The gap can persist after failure or a process crash. Check the job controller and job logs for liveness, and use the committed availability checks to determine whether search can serve requests.

| Article transition | Search effect |
| --- | --- |
| Create or edit a draft | The article stays outside the index. |
| Publish | The article and its search document commit together. |
| Edit a published article | The search document updates in the same transaction as the article and its tags. |
| Unpublish or delete | The transaction removes the article from search. |

At startup the server reads OAuth provider configuration in one snapshot of the application connection. Each replica starts with its search connection closed and serves the index already committed in SQLite. If that index is not ready, the server logs a warning at startup.

| Reader transition | Search effect |
| --- | --- |
| Closed → open | The first valid search request opens the replica's read-only SQLite connection. Each request reads readiness and results in one transaction. |
| Open → closed | A database error drops the connection. The next valid request opens it again. |
| Reader busy | A request that waits more than two seconds for the reader gets 503. |

| Browser state | When it applies |
| --- | --- |
| Idle | The query is empty. |
| Loading | The current query and page are being fetched. |
| Success | The current response contains results. |
| Empty | The current response contains zero items, including an out-of-range page. |
| Invalid | The current request returns 400. |
| Unready | The current request returns 503. |
| Error | The current request fails for another reason. |

Changing the query or page aborts the preceding request. Only the request still associated with the current query and page can update the browser state.

#### Monitoring and recovery

Scrape `/metrics` and track search failures by HTTP status. For example, this Prometheus query counts failures over five minutes.

```promql
sum by (status) (
  increase(axum_http_requests_total{method="GET", endpoint="/api/v2/search/", status=~"5.."}[5m])
)
```

For slow `GET /blog/{path}` requests, compare per-instance increases in `egoroff_blog_article_duration_seconds_sum` by `phase` with `axum_http_requests_duration_seconds_sum` for the same route and time window. Use the corresponding `_count` increases to compare mean durations. The `queue` phase measures blocking-pool and SQLite mutex waits, `lookup` measures SQLite reads including remaps, and `render` measures article rendering and cache work including typograph. The application labels article timing samples only by phase. HTTP duration also covers middleware and page template rendering.

Check reindex job exit codes and logs alongside the HTTP metrics. Exit 0 confirms the selected sources completed or were already current. A partial refresh can exit 0 and report `ready: false` when another source still needs work. Probe `/api/v2/search/?q=apache&start=1` to confirm HTTP 200 after recovery. A 503 body of `search is busy` indicates reader contention, while `search index is not ready` indicates an availability check failed.

If the index is unready, check the per-source generations and formats in `search_state` and count rows in `search_post_pending` and `search_download_pending` through a read-only SQLite connection. Finish or stop older jobs and retire older application writers before rerunning a refresh from the current release image. Use `--source bootstrap` to recover blog and downloads together, `--source static` to recover the release content, or a single source when the affected source is known. For an inventory refresh that failed while serving an earlier snapshot, rerun `--source downloads` after the file store is healthy.

## Development

### Project Structure

```
egoroff.spb.ru/
├── egoroff/           # Rust workspace
│   ├── kernel/       # Core business logic
│   ├── server/       # HTTP server
│   └── egoroff/      # Main CLI application
├── ui/               # Vue.js frontend
├── apache/           # Apache documentation
├── templates/        # Template files
└── static/           # Static assets
```

### Available Commands

After installing frontend dependencies, run `just check` from the repository root to reproduce the PR checks. It checks formatting, lints and tests the UI, builds the frontend and Apache documentation, then runs Clippy, builds Rust and tests the workspace.

**Backend** (from `egoroff/`):

- `cargo build` — build workspace (debug)
- `cargo build --release` — production binary
- `cargo test` — test all workspace members
- `cargo clippy --workspace --all-targets --all-features -- -D warnings -W clippy::pedantic` — lint
- `cargo run -- server` — start the web server
- `cargo run -- version` — show version information

**Frontend** (from `ui/`):

- `bun install` — install dependencies
- `bun run build` — production build to `static/dist/`
- `bun run devbuild` — development build to `static/dist/`
- `bun run typecheck` — check TypeScript and Vue components
- `bun test` — run frontend tests
- `bun run lint` — lint UI sources, tests, scripts and configuration files

### Code Quality

The project enforces strict Rust linting:
- No unsafe code allowed
- Comprehensive error handling
- Async/await patterns
- Type safety throughout
- Run `cargo clippy` and `bun run lint` before committing

## License

This project is licensed under the terms specified in the LICENSE.txt file.

## Contributing

1. Fork the repository
2. Create a feature branch
3. Make your changes
4. Add tests if applicable
5. Submit a pull request

## Contact

For questions or issues, please open an issue on GitHub or contact the maintainer.

