-- A token scope for short links alone (docs/SKELETON.md section 9, item 48).
--
-- Not upstream. ShareX's URL shortener is an uploader with a token of its own,
-- in a plain text file; `links` is the narrowest credential that can do its
-- job (`POST /api/shortlinks`). Every stored token keeps its scope: the only
-- change is that the check now also admits 'links'.
ALTER TABLE "api_tokens" DROP CONSTRAINT "api_tokens_scope_check";--> statement-breakpoint
ALTER TABLE "api_tokens" ADD CONSTRAINT "api_tokens_scope_check" CHECK ("api_tokens"."scope" in ('upload', 'links', 'read', 'write', 'full'));
