-- Prefix indexes keep one- and two-character searches index-backed.
CREATE INDEX IF NOT EXISTS idx_words_lower_prefix
    ON words (lower(word) text_pattern_ops);

CREATE INDEX IF NOT EXISTS idx_abbreviations_lower_prefix
    ON abbreviations (lower(abbreviation) text_pattern_ops);
