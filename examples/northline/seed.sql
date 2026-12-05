\set ON_ERROR_STOP on
\getenv reader_password NORTHLINE_READER_PASSWORD
BEGIN;
CREATE ROLE northline_reader LOGIN PASSWORD :'reader_password' CONNECTION LIMIT 8;
REVOKE ALL ON DATABASE northline FROM PUBLIC;
GRANT CONNECT ON DATABASE northline TO northline_reader;
REVOKE ALL ON SCHEMA public FROM PUBLIC;
CREATE SCHEMA operations;
CREATE TABLE operations.projects (
  id text PRIMARY KEY, name text NOT NULL, superintendent text NOT NULL, milestone text NOT NULL, milestone_date date NOT NULL
);
CREATE TABLE operations.purchase_orders (
  id text PRIMARY KEY, project_id text NOT NULL REFERENCES operations.projects,
  material text NOT NULL, supplier text NOT NULL, required_on date NOT NULL, promised_on date NOT NULL, received_on date
);
CREATE TABLE operations.inspections (
  id text PRIMARY KEY, project_id text NOT NULL REFERENCES operations.projects,
  trade text NOT NULL, inspected_on date NOT NULL, outcome text NOT NULL, follow_up text NOT NULL
);
INSERT INTO operations.projects VALUES
 ('PRJ-014','Alder Street Library','Dana Bell','Steel erection','2026-05-18'),
 ('PRJ-027','Harbor Pump Station','Jules Reed','Equipment installation','2026-05-20'),
 ('PRJ-038','Mesa School Addition','Alex Tran','Interior framing','2026-05-25');
INSERT INTO operations.purchase_orders VALUES
 ('PO-441','PRJ-014','Structural steel','Hearth Steel','2026-05-15','2026-05-21',NULL),
 ('PO-467','PRJ-014','Anchor bolts','Kestrel Supply','2026-05-14','2026-05-13','2026-05-13'),
 ('PO-518','PRJ-027','Pump skid','Delta Works','2026-05-19','2026-05-18',NULL),
 ('PO-539','PRJ-038','Metal studs','Westline Metals','2026-05-22','2026-05-20',NULL);
INSERT INTO operations.inspections VALUES
 ('IN-082','PRJ-014','Anchor bolt layout','2026-05-12','correction required','Resurvey grid C4 and schedule reinspection.'),
 ('IN-094','PRJ-027','Pump foundation','2026-05-13','passed','Released for equipment installation.'),
 ('IN-109','PRJ-038','Slab elevation','2026-05-14','passed','Released for framing.');
GRANT USAGE ON SCHEMA operations TO northline_reader;
GRANT SELECT ON operations.projects, operations.purchase_orders, operations.inspections TO northline_reader;
ALTER ROLE northline_reader SET default_transaction_read_only TO on;
ALTER ROLE northline_reader SET statement_timeout TO '3s';
COMMIT;
