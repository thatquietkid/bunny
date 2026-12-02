//! Masking of personal details before any text leaves the machine.
//!
//! Every transcript and every tool result that is about to be sent to the LLM
//! goes through `mask` first. Email addresses, phone numbers, long card or
//! account numbers become `[email]`, `[phone]` and `[number]`. The model can
//! still summarise and reason about the text, but the raw details never reach
//! the provider.
//!
//! The counter it returns lets the UI say "2 details masked" instead of hiding
//! the fact that something was changed.

use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Masked {
    pub text: String,
    /// How many details were replaced.
    pub redactions: usize,
}

fn email() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)[a-z0-9._%+\-]+@[a-z0-9.\-]+\.[a-z]{2,}").expect("email pattern")
    })
}

fn phone_international() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // +44 7700 900123, +1 (555) 010-9999
        Regex::new(r"\+\d{1,3}(?:[\s.\-]?\(?\d{1,4}\)?){2,5}").expect("phone pattern")
    })
}

fn phone_local() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // 555-010-9999, 555 010 9999
        Regex::new(r"\b\(?\d{3}\)?[\s.\-]\d{3}[\s.\-]\d{4}\b").expect("local phone pattern")
    })
}

fn long_number() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b\d(?:[\d \-]{8,})\d\b").expect("number pattern"))
}

// New PII patterns for names, addresses, passwords, government IDs

fn person_name() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Matches capitalized names: "John Smith", "Mary Jane Watson", "Dr. John Doe"
        // Limited to 2-4 words, each starting with capital letter
        Regex::new(r"\b(?:Dr|Mr|Mrs|Ms|Prof)\.?\s+[A-Z][a-z]+(?:\s+[A-Z][a-z]+){1,3}\b").expect("name pattern")
    })
}

fn street_address() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Matches US-style addresses: "123 Main St", "456 Oak Avenue, Apt 4B"
        Regex::new(r"\b\d{1,5}\s+[A-Z][a-z]+(?:\s+[A-Z][a-z]+)*(?:\s+(?:St|Street|Ave|Avenue|Rd|Road|Blvd|Boulevard|Dr|Drive|Ln|Lane|Ct|Court|Pl|Place|Way|Cir|Circle|Pkwy|Parkway)\.?)(?:[,.\s]+\s*(?:Apt|Unit|Suite|#)\s*\w+)?\b").expect("address pattern")
    })
}

fn password_token() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Matches passwords, API keys, tokens: "password123", "api_key=abc123", "Bearer xyz..."
        Regex::new(r"(?i)(?:password|passwd|pwd|secret|token|api[_-]?key|auth[_-]?token|bearer)\s*[:=]\s*\S+").expect("password pattern")
    })
}

fn ssn() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // US SSN: 123-45-6789 or 123456789
        Regex::new(r"\b\d{3}-?\d{2}-?\d{4}\b").expect("ssn pattern")
    })
}

fn credit_card() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Credit card: 16 digits in groups of 4
        Regex::new(r"\b\d{4}[- ]?\d{4}[- ]?\d{4}[- ]?\d{4}\b").expect("credit card pattern")
    })
}

fn digits(text: &str) -> usize {
    text.chars().filter(char::is_ascii_digit).count()
}

/// Replace personal details with stable placeholders.
pub fn mask(text: &str) -> Masked {
    let mut redactions = 0;
    let mut out = text.to_string();

    // Passwords/tokens first - they may contain email-like patterns
    out = password_token()
        .replace_all(&out, |_: &regex::Captures<'_>| {
            redactions += 1;
            "[password]"
        })
        .into_owned();

    // Emails first: a phone-like run inside an address is part of the address.
    out = email()
        .replace_all(&out, |_: &regex::Captures<'_>| {
            redactions += 1;
            "[email]"
        })
        .into_owned();

    out = phone_international()
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            // Require enough digits so dates like +1 2026 are left alone.
            if digits(&caps[0]) >= 8 {
                redactions += 1;
                "[phone]".to_string()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    out = phone_local()
        .replace_all(&out, |_: &regex::Captures<'_>| {
            redactions += 1;
            "[phone]"
        })
        .into_owned();

    // Credit card before generic long numbers so 16-digit cards get [credit_card]
    out = credit_card()
        .replace_all(&out, |_: &regex::Captures<'_>| {
            redactions += 1;
            "[credit_card]"
        })
        .into_owned();

    out = long_number()
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            if digits(&caps[0]) >= 12 {
                redactions += 1;
                "[number]".to_string()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    // SSN
    out = ssn()
        .replace_all(&out, |_: &regex::Captures<'_>| {
            redactions += 1;
            "[ssn]"
        })
        .into_owned();

    // Names (after emails so "John Smith <john@smith.com>" doesn't double-match)
    out = person_name()
        .replace_all(&out, |_: &regex::Captures<'_>| {
            redactions += 1;
            "[name]"
        })
        .into_owned();

    // Addresses
    out = street_address()
        .replace_all(&out, |_: &regex::Captures<'_>| {
            redactions += 1;
            "[address]"
        })
        .into_owned();

    Masked {
        text: out,
        redactions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_addresses_are_replaced() {
        let masked = mask("Reply to jane.doe+island@example.co.uk before Friday.");
        assert_eq!(masked.text, "Reply to [email] before Friday.");
        assert_eq!(masked.redactions, 1);
    }

    #[test]
    fn phone_numbers_are_replaced_in_both_shapes() {
        let masked = mask("Call +44 7700 900123 or 555-010-9999 today.");
        assert_eq!(masked.text, "Call [phone] or [phone] today.");
        assert_eq!(masked.redactions, 2);
    }

    #[test]
    fn card_like_numbers_are_replaced_but_dates_are_not() {
        let masked = mask("Card 4111 1111 1111 1111 expires 09/2027.");
        assert_eq!(masked.text, "Card [credit_card] expires 09/2027.");
        assert_eq!(masked.redactions, 1);
    }

    #[test]
    fn ordinary_text_is_untouched() {
        let original = "Summarise this: lunch moved to 13:30 on 12 March 2027.";
        let masked = mask(original);
        assert_eq!(masked.text, original);
        assert_eq!(masked.redactions, 0);
    }

    #[test]
    fn several_details_are_counted() {
        let masked = mask("a@b.co and c@d.io and +1 555 010 9999");
        assert_eq!(masked.redactions, 3);
        assert!(!masked.text.contains('@'));
    }

    #[test]
    fn ssn_is_replaced() {
        let masked = mask("My SSN is 123-45-6789");
        assert_eq!(masked.text, "My SSN is [ssn]");
        assert_eq!(masked.redactions, 1);
    }

    #[test]
    fn credit_card_is_replaced() {
        let masked = mask("Card 4111 1111 1111 1111");
        assert_eq!(masked.text, "Card [credit_card]");
        assert_eq!(masked.redactions, 1);
    }

    #[test]
    fn person_name_is_replaced() {
        let masked = mask("Dr. John Smith and Mrs. Jane Doe");
        assert_eq!(masked.text, "[name] and [name]");
        assert_eq!(masked.redactions, 2);
    }

    #[test]
    fn street_address_is_replaced() {
        let masked = mask("Send to 123 Main St, Apt 4B");
        assert_eq!(masked.text, "Send to [address]");
        assert_eq!(masked.redactions, 1);
    }

    #[test]
    fn password_token_is_replaced() {
        let masked = mask("api_key=abc123secret");
        assert_eq!(masked.text, "[password]");
        assert_eq!(masked.redactions, 1);
    }
}