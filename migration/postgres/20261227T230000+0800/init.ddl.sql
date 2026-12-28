ALTER TABLE vms_backends DROP CONSTRAINT vms_backends_kind_check;
UPDATE vms_backends
SET kind = 'api', config = jsonb_set(config::jsonb, '{kind}', '"api"')::text
WHERE kind = 'upstream';
ALTER TABLE vms_backends
    ADD CONSTRAINT vms_backends_kind_check CHECK (kind IN ('api','database','command','relay'));
