# Search

Search runs inside PostgreSQL; Elasticsearch is not required.

## Why PostgreSQL

Dictionary words, abbreviations, and PDFs are already stored in PostgreSQL. Keeping search there avoids a second copy of the data, periodic re-indexing, cross-service consistency gaps, and Elasticsearch's JVM and memory reservation. PostgreSQL `pg_trgm` indexes already exist for the dictionary and abbreviation fields (and PDF title/content), and the application uses them for case-insensitive substring matches and typo-tolerant ranking.

This is a deliberately small, low-operational-cost search implementation. It is appropriate for the current catalogue/search behavior. If relevance requirements or corpus size outgrow it, benchmark before adding a dedicated engine; do not reintroduce an index that can silently lag the source of truth.

## Query behavior

- Dictionary: prefix and substring matches, plus trigram similarity ranking for terms of at least three characters.
- Abbreviations: prefix/substring matching on the abbreviation and full form, with trigram-ranked fuzzy abbreviation results for longer terms.
- Search results remain capped (50 dictionary results and 100 abbreviation results), and existing Redis response caching remains in place. An unfiltered abbreviation listing remains sorted and unpaginated to match the current endpoint behavior.
- One- and two-character searches are limited to prefix matches. A leading-wildcard trigram query for such terms cannot use a useful trigram and risks scanning the whole catalogue.
- Search is parameterized; query strings are escaped as LIKE literals.

## Indexes and operations

`src/db/migrations/001_initial_schema.sql` enables `pg_trgm` and creates GIN trigram indexes for `words.word`, `abbreviations.abbreviation`, `abbreviations.full_form`, and PDF title/content. `003_search_indexes_postgres.sql` adds small functional B-tree pattern indexes for case-insensitive prefixes, which keeps one- and two-character queries indexed too. Confirm the query plan with `EXPLAIN (ANALYZE, BUFFERS)` against production-like data before changing index or ranking behavior. GIN indexes cost storage and write I/O, so avoid duplicating them without evidence.

PostgreSQL is now the only search dependency. There is no search container, URL setting, sync job, or secondary index to rebuild.
