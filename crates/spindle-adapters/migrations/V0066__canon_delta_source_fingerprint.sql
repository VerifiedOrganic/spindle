-- New proposals bind to the scene revision used during mining. Earlier
-- proposals have no trustworthy revision to backfill and retain NULL.
ALTER TABLE canon_delta ADD COLUMN source_fingerprint TEXT;
