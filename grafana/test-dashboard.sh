#!/usr/bin/env bash
# Run with bash grafana/test-dashboard.sh (requires jq and promtool).
set -euo pipefail

dashboard="$(dirname "$0")/egoroff-spb-ru.json"
jq -e '
  .spec.elements as $panels |
  all($panels[].spec | select(.vizConfig.group == "stat");
    all(.data.spec.queries[].spec.query.spec; .instant == true and .range == false))
  and all($panels[].spec | select(.vizConfig.group == "timeseries" or .vizConfig.group == "heatmap");
    .data.spec.queryOptions.maxDataPoints == 360
    and all(.data.spec.queries[].spec.query.spec; .range == true and .instant == false))
  and ($panels["panel-12"].spec.vizConfig.spec.fieldConfig.defaults.custom.showPoints == "always")
  and any(.spec.variables[].spec; .name == "endpoint" and (.query.spec.query | contains("job=\"$job\"")))
' "$dashboard" > /dev/null

queries=$(jq -e '
  [.spec.elements[].spec | .id as $panel | .data.spec.queries[].spec |
    {key: ("p\($panel)" + .refId), value: .query.spec.expr}
  ] | from_entries | map_values(
    if contains("job=\"$job\"") then . else error("Missing job filter") end
    | gsub("[$]job"; "blog") | gsub("[$]endpoint"; ".*")
    | gsub("[$]__range"; "5m") | gsub("[$]__(rate_)?interval"; "1m")
  )
' "$dashboard")

jq '{groups: [{name: "dashboard", rules: [to_entries[] |
  {record: ("dashboard:" + .key), expr: .value}]}]}' <<< "$queries" |
  promtool check rules /dev/stdin

# Quote each expression as a YAML string, preserving the PromQL line breaks.
panel_query() {
  jq -ce --arg key "p${1}A" '.[$key]' <<< "$queries"
}

promtool test rules /dev/stdin <<YAML
evaluation_interval: 15s
tests:
  - name: First 5xx and 4xx after a successful scrape, with unrelated traffic
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '1+0x20'
      - series: 'axum_http_requests_total{job="blog",instance="a",endpoint="/",method="GET",status="200"}'
        values: '10 10 10+1x18'
      - series: 'axum_http_requests_total{job="blog",instance="a",endpoint="/",method="GET",status="500"}'
        values: '_ _ _ 1+0x17'
      - series: 'axum_http_requests_total{job="blog",instance="a",endpoint="/",method="GET",status="404"}'
        values: '_x20 1'
      - series: 'axum_http_requests_total{job="other",instance="a",endpoint="/",status="200"}'
        values: '10+5x20'
    promql_expr_test:
      - expr: $(panel_query 2)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.05}]
      - expr: $(panel_query 3)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.05}]
      - expr: $(panel_query 13)
        eval_time: 5m
        exp_samples: [{labels: '{endpoint="/",method="GET"}', value: 20}]

  - name: A new counter that resets during the window
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '1+0x20'
      - series: 'axum_http_requests_total{job="blog",instance="a",endpoint="/",method="GET",status="500"}'
        values: '_ 1 2 0+0x17'
    promql_expr_test:
      - expr: $(panel_query 2)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 1}]
      - expr: $(panel_query 3)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0}]

  - name: Counter resets on the first scrape and recovers to its previous value
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '1+0x20'
      - series: 'axum_http_requests_total{job="blog",instance="a",endpoint="/",method="GET",status="500"}'
        values: '19 0+1x19'
    promql_expr_test:
      - expr: $(panel_query 13)
        eval_time: 5m
        exp_samples: [{labels: '{endpoint="/",method="GET"}', value: 19}]

  - name: Idle endpoint and a counter returning after a failed scrape
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '0 1+0x19'
      - series: 'axum_http_requests_total{job="blog",instance="a",endpoint="/",status="200"}'
        values: '_ 100+0x19'
    promql_expr_test:
      - expr: $(panel_query 2)
        eval_time: 5m
        exp_samples: []
      - expr: $(panel_query 3)
        eval_time: 5m
        exp_samples: []

  - name: Isolated in-flight request between graph steps
    input_series:
      - series: 'axum_http_requests_pending{job="blog",instance="a",endpoint="/",method="GET"}'
        values: '0 0 1 0 0'
    promql_expr_test:
      - expr: $(panel_query 12)
        eval_time: 1m
        exp_samples:
          - labels: '{job="blog",instance="a",endpoint="/",method="GET"}'
            value: 1
      - expr: $(panel_query 6)
        eval_time: 1m
        exp_samples: [{labels: '{}', value: 0}]

  - name: First requests to the same endpoint with different methods
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '1+0x20'
      - series: 'axum_http_requests_duration_seconds_count{job="blog",instance="a",endpoint="/token",method="GET"}'
        values: '_ _ 1+0x18'
      - series: 'axum_http_requests_duration_seconds_sum{job="blog",instance="a",endpoint="/token",method="GET"}'
        values: '_ _ 0.25+0x18'
      - series: 'axum_http_requests_duration_seconds_count{job="blog",instance="a",endpoint="/token",method="POST"}'
        values: '_ _ 1+0x18'
      - series: 'axum_http_requests_duration_seconds_sum{job="blog",instance="a",endpoint="/token",method="POST"}'
        values: '_ _ 0.75+0x18'
    promql_expr_test:
      - expr: $(panel_query 14)
        eval_time: 5m
        exp_samples:
          - labels: '{endpoint="/token",method="GET"}'
            value: 0.25
          - labels: '{endpoint="/token",method="POST"}'
            value: 0.75
      - expr: $(panel_query 5)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.5}]

  - name: Latency includes a single early request until it leaves the selected range
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '1+0x40'
      - series: 'axum_http_requests_duration_seconds_bucket{job="blog",instance="a",endpoint="/",le="0.01"}'
        values: '_ _ 1+0x38'
      - series: 'axum_http_requests_duration_seconds_bucket{job="blog",instance="a",endpoint="/",le="+Inf"}'
        values: '_ _ 1+0x38'
      - series: 'axum_http_requests_duration_seconds_sum{job="blog",instance="a",endpoint="/"}'
        values: '_ _ 0.008+0x38'
      - series: 'axum_http_requests_duration_seconds_count{job="blog",instance="a",endpoint="/"}'
        values: '_ _ 1+0x38'
    promql_expr_test:
      - expr: $(panel_query 4)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.0095}]
      - expr: $(panel_query 5)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.008}]
      - expr: $(panel_query 4)
        eval_time: 10m
        exp_samples: []
      - expr: $(panel_query 5)
        eval_time: 10m
        exp_samples: []

  - name: A new request series disappearing before the end of the range
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '1+0x20'
      - series: 'axum_http_requests_total{job="blog",instance="a",endpoint="/",method="GET",status="500"}'
        values: '_ _ 1 stale'
      - series: 'axum_http_requests_duration_seconds_bucket{job="blog",instance="a",endpoint="/",le="0.01"}'
        values: '_ _ 1 stale'
      - series: 'axum_http_requests_duration_seconds_bucket{job="blog",instance="a",endpoint="/",le="+Inf"}'
        values: '_ _ 1 stale'
      - series: 'axum_http_requests_duration_seconds_sum{job="blog",instance="a",endpoint="/"}'
        values: '_ _ 0.008 stale'
      - series: 'axum_http_requests_duration_seconds_count{job="blog",instance="a",endpoint="/"}'
        values: '_ _ 1 stale'
    promql_expr_test:
      - expr: $(panel_query 2)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 1}]
      - expr: $(panel_query 4)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.0095}]
      - expr: $(panel_query 5)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.008}]

  - name: A reset at the left boundary applies to every latency bucket
    input_series:
      - series: 'up{job="blog",instance="a"}'
        values: '1+0x20'
      - series: 'axum_http_requests_duration_seconds_count{job="blog",instance="a",endpoint="/"}'
        values: '10 0 20+0x18'
      - series: 'axum_http_requests_duration_seconds_bucket{job="blog",instance="a",endpoint="/",le="0.01"}'
        values: '10 0 19+0x18'
      - series: 'axum_http_requests_duration_seconds_bucket{job="blog",instance="a",endpoint="/",le="0.025"}'
        values: '10 0 20+0x18'
      - series: 'axum_http_requests_duration_seconds_bucket{job="blog",instance="a",endpoint="/",le="+Inf"}'
        values: '10 0 20+0x18'
    promql_expr_test:
      - expr: $(panel_query 4)
        eval_time: 5m
        exp_samples: [{labels: '{}', value: 0.01}]
YAML
