/**
 * PostgreSQL-backed search for dictionary entries and abbreviations.
 *
 * The searchable records are already canonical in PostgreSQL, so searching
 * there avoids a second index, background synchronization, and an additional
 * always-on service. `pg_trgm` indexes support the substring/fuzzy predicates.
 */

const { getPool } = require('../db/postgres');

const escapeLike = (value) => value.replace(/[\\%_]/g, '\\$&');

const searchWords = async (query, limit = 50) => {
    const term = String(query || '').trim();
    if (!term) return [];

    const pool = getPool();
    const prefix = `${escapeLike(term)}%`;
    const contains = `%${escapeLike(term)}%`;
    const shortTerm = [...term].length < 3;
    const { rows } = await pool.query(
        `SELECT id AS "_id", word, meanings,
                COALESCE(synonyms, ARRAY[]::text[]) AS synonyms,
                COALESCE(antonyms, ARRAY[]::text[]) AS antonyms,
                CASE WHEN lower(word) LIKE lower($2) ESCAPE '\\' THEN 1::real
                     ELSE similarity(lower(word), lower($1)) END AS score
         FROM words
         WHERE lower(word) LIKE lower($2) ESCAPE '\\'
            OR ($3::boolean = false AND (word ILIKE $4 ESCAPE '\\' OR word % upper($1)))
         ORDER BY CASE WHEN lower(word) = lower($1) THEN 0
                       WHEN lower(word) LIKE lower($2) ESCAPE '\\' THEN 1 ELSE 2 END,
                  score DESC, word ASC
         LIMIT $5`,
        [term, prefix, shortTerm, contains, Math.min(Math.max(Number(limit) || 50, 1), 100)]
    );
    return rows;
};

const searchAbbreviations = async (query, limit = 100) => {
    const term = String(query || '').trim();
    if (!term) return [];

    const prefix = `${escapeLike(term)}%`;
    const contains = `%${escapeLike(term)}%`;
    const shortTerm = [...term].length < 3;
    const { rows } = await getPool().query(
        `SELECT id AS "_id", abbreviation, full_form AS "fullForm",
                greatest(similarity(lower(abbreviation), lower($1)),
                         similarity(lower(full_form), lower($1))) AS score
         FROM abbreviations
         WHERE lower(abbreviation) LIKE lower($2) ESCAPE '\\'
            OR ($3::boolean = false AND (
                abbreviation ILIKE $4 ESCAPE '\\' OR full_form ILIKE $4 ESCAPE '\\'
                OR abbreviation % upper($1)
            ))
         ORDER BY CASE WHEN lower(abbreviation) = lower($1) THEN 0
                       WHEN lower(abbreviation) LIKE lower($2) ESCAPE '\\' THEN 1 ELSE 2 END,
                  score DESC, abbreviation ASC
         LIMIT $5`,
        [term, prefix, shortTerm, contains, Math.min(Math.max(Number(limit) || 100, 1), 200)]
    );
    return rows;
};

module.exports = { searchWords, searchAbbreviations };
