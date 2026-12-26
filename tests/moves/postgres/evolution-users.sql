CREATE TABLE public.instances (
    id uuid NOT NULL,
    name text,
    token text,
    webhook text,
    rabbitmq_enable text,
    web_socket_enable text,
    nats_enable text,
    jid text,
    qrcode text,
    connected boolean,
    expiration bigint,
    disconnect_reason text,
    events text,
    os_name text,
    proxy text,
    client_name text,
    created_at timestamp with time zone,
    always_online boolean DEFAULT false,
    reject_call boolean DEFAULT false,
    msg_reject_call text DEFAULT ''::text,
    read_messages boolean DEFAULT false,
    ignore_groups boolean DEFAULT false,
    ignore_status boolean DEFAULT false
);
CREATE TABLE public.labels (
    id uuid NOT NULL,
    instance_id uuid,
    label_id text,
    label_name text,
    label_color text,
    predefined_id text
);
CREATE TABLE public.messages (
    id uuid NOT NULL,
    message_id text,
    "timestamp" text,
    status text,
    source text,
    referral jsonb
);
CREATE TABLE public.runtime_configs (
    id bigint NOT NULL,
    key character varying(100) NOT NULL,
    value text NOT NULL,
    created_at timestamp with time zone,
    updated_at timestamp with time zone
);
CREATE SEQUENCE public.runtime_configs_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;
ALTER SEQUENCE public.runtime_configs_id_seq OWNED BY public.runtime_configs.id;
ALTER TABLE ONLY public.runtime_configs ALTER COLUMN id SET DEFAULT nextval('public.runtime_configs_id_seq'::regclass);
INSERT INTO public.instances VALUES ('11111111-1111-4111-8111-111111111111', 'shop', 'a-made-up-token', 'https://example.com/hook', NULL, NULL, NULL, '6281100001001:7@s.whatsapp.net', NULL, true, NULL, NULL, 'MESSAGE,READ_RECEIPT,PRESENCE', NULL, '', NULL, '2026-12-20 08:00:00+00', false, true, '', false, false, false);
INSERT INTO public.instances VALUES ('22222222-2222-4222-8222-222222222222', 'office', 'another-token', '', NULL, NULL, NULL, '6281100001002:7@s.whatsapp.net', NULL, false, NULL, NULL, 'ALL', NULL, '{"protocol":"http","host":"proxy.example.com","port":"3128","username":"us er","password":"p@ss"}', NULL, '2026-12-20 09:00:00+00', false, false, '', false, false, false);
INSERT INTO public.runtime_configs VALUES (1, 'instance_id', '56030d5b-535c-4507-8e53-015c4d0c323a', '2026-12-26 01:46:20.126932+00', '2026-12-26 01:46:20.126932+00');
SELECT pg_catalog.setval('public.runtime_configs_id_seq', 1, true);
ALTER TABLE ONLY public.instances
    ADD CONSTRAINT instances_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.labels
    ADD CONSTRAINT labels_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.messages
    ADD CONSTRAINT messages_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.runtime_configs
    ADD CONSTRAINT runtime_configs_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.instances
    ADD CONSTRAINT uni_instances_token UNIQUE (token);
ALTER TABLE ONLY public.messages
    ADD CONSTRAINT uni_messages_message_id UNIQUE (message_id);
CREATE UNIQUE INDEX idx_runtime_configs_key ON public.runtime_configs USING btree (key);
