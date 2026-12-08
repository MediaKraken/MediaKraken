#[allow(dead_code)]
pub mod filters {
    pub fn t_as_i64<T: std::fmt::Display>(s: T) -> i64 {
        let s = s.to_string();
        if let Ok(value) = s.parse::<i64>() {
            return value;
        }

        if let Ok(value) = s.parse::<f64>()
            && value.is_finite()
        {
            return value.round() as i64;
        }

        0
    }

    pub fn t_as_u64<T: std::fmt::Display>(s: T) -> u64 {
        let s = s.to_string();
        s.parse::<u64>().unwrap_or(0)
    }

    #[askama::filter_fn]
    pub fn space_to_html<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        let s = s.to_string();
        Ok(s.replace(" ", "%20"))
    }

    #[askama::filter_fn]
    pub fn url_encode<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        Ok(urlencoding::encode(&s.to_string()).into_owned())
    }

    #[askama::filter_fn]
    pub fn slash_to_asterik<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        let s = s.to_string();
        Ok(s.replace("/", "*"))
    }

    #[askama::filter_fn]
    pub fn replace<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
        a: &str,
        b: &str,
    ) -> askama::Result<String> {
        let s = s.to_string();
        Ok(s.replace(a, b))
    }

    #[askama::filter_fn]
    pub fn number_format<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        let result = mk_lib_common::mk_lib_common_internationalization::mk_lib_common_internationalization_number_format(t_as_i64(s));
        Ok(result)
    }

    #[askama::filter_fn]
    pub fn number_format_locale<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
        locale_name: &str,
    ) -> askama::Result<String> {
        let result = mk_lib_common::mk_lib_common_internationalization::
            mk_lib_common_internationalization_number_format_locale(t_as_i64(s), Some(locale_name));
        Ok(result)
    }

    #[askama::filter_fn]
    pub fn byte_format<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        let raw = s.to_string();
        let value = raw.parse::<u64>().unwrap_or(0);
        match mk_lib_common::mk_lib_common_bytesize::mk_lib_common_bytesize(value) {
            Ok(result) => Ok(result),
            Err(error) => {
                tracing::warn!(?error, raw = %raw, "byte_format filter failed; returning raw value");
                Ok(raw)
            }
        }
    }

    #[askama::filter_fn]
    pub fn cpu_format<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        let raw = s.to_string();
        let millis: u64 = raw.parse().unwrap_or(0);
        Ok(format!("{:.1} cores", millis as f64 / 1000.0))
    }

    #[askama::filter_fn]
    pub fn unquote_json<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        let s = s.to_string();
        Ok(s.replace("\"", ""))
    }

    /// Renders a `" (YYYY)"` suffix when the input starts with a four-digit
    /// year, for showing e.g. "Inception (2010)" behind a title.
    ///
    /// Handles plain date strings (movie `release_date`, like
    /// `"2010-07-16"`) and json values (tv `first_air_date`: its `Display`
    /// wraps strings in quotes, which are stripped here; `null` yields
    /// nothing). Returns an empty string when no year is present, so
    /// templates can append it directly to the title.
    #[askama::filter_fn]
    pub fn year_suffix<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        let s = s.to_string();
        let s = s.trim_matches('"');
        let year: String = s.chars().take(4).collect();
        if year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()) {
            Ok(format!(" ({year})"))
        } else {
            Ok(String::new())
        }
    }

    /// Escapes a JSON document so it can be embedded in a
    /// `<script type="application/json">` block without any chance of
    /// breaking out of it.
    ///
    /// serde_json does not escape `<`, `>` or `&`, so a JSON string value
    /// containing `</script><script>...` would terminate the script element
    /// and inject markup (stored XSS). Replacing those characters with their
    /// `\uXXXX` JSON escapes is transparent to every JSON parser —
    /// `JSON.parse` and serde both decode them back to the original
    /// characters — while the emitted text can no longer contain `<`, so the
    /// script block (and any `<!--` sequence) is inert.
    ///
    /// Chain it with `|safe` so askama does not additionally HTML-escape the
    /// result (that would turn the JSON `"` quotes into `&quot;` and break
    /// parsing): `{{ value|json_script_safe|safe }}`.
    pub(crate) fn escape_json_for_script(json: &str) -> String {
        let mut escaped = String::with_capacity(json.len());
        for c in json.chars() {
            match c {
                '<' => escaped.push_str("\\u003c"),
                '>' => escaped.push_str("\\u003e"),
                '&' => escaped.push_str("\\u0026"),
                _ => escaped.push(c),
            }
        }
        escaped
    }

    #[askama::filter_fn]
    pub fn json_script_safe<T: std::fmt::Display>(
        s: T,
        _env: &dyn askama::Values,
    ) -> askama::Result<String> {
        Ok(escape_json_for_script(&s.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::filters::escape_json_for_script;

    #[test]
    fn json_script_safe_blocks_script_breakout() {
        let hostile = r#"{"route_key": "</script><script>alert(1)</script>"}"#;
        let escaped = escape_json_for_script(hostile);
        // No raw `<` can survive, so the script element cannot be terminated
        // or opened by the payload.
        assert!(!escaped.contains('<'));
        assert!(!escaped.contains('>'));
        assert!(!escaped.contains('&'));
        // The escapes are standard JSON unicode escapes...
        assert!(escaped.contains("\\u003c/script\\u003e"));
        // ...and decode back to the original document.
        let parsed: serde_json::Value = serde_json::from_str(&escaped).unwrap();
        assert_eq!(
            parsed["route_key"].as_str().unwrap(),
            "</script><script>alert(1)</script>"
        );
        // Quotes are untouched (the template chains `|safe` for them).
        assert!(escaped.contains('"'));
    }

    #[test]
    fn json_script_safe_passes_plain_json_through() {
        let plain = r#"{"a": 1, "b": "x y"}"#;
        assert_eq!(escape_json_for_script(plain), plain);
    }
}
