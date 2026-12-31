# Operations

For whoever keeps Veyra running.

## Processes

| Process | Does | If it is down |
|---|---|---|
| `veyra-api` | Dashboard, API, webhooks, agent connections | The dashboard cannot be opened. Environments keep running |
| `veyra-worker` | Deploys, deletes, notifies | Work waits in the queue, then goes on |
| `veyra-scheduler` | Time limits, schedules, reconciling | Time limits are late. Agents still end environments when Veyra is out of reach |

You can run more than one of each. Another worker takes over from one that died, and only one scheduler works at a time. All state is in PostgreSQL.

## Monitoring

| Address | Says |
|---|---|
| `/healthz` | The process is alive |
| `/readyz` | The database can be reached too |
| port 9090, `/metrics` | Prometheus metrics |

| Metric | Meaning |
|---|---|
| `veyra_environments{status}` | Environments that exist, by status |
| `veyra_deployments_total{status}` | Finished deployments, by result |
| `veyra_queue_jobs{kind,status}` | What is in the queue, without what is done |
| `veyra_clusters{status}` | Clusters, by status |
| `veyra_environments_expired_total` | Environments whose time ran out |
| `veyra_phase_duration_seconds` | How long each phase took: `provision`, `build`, `deploy`, `cleanup` |

### Giving Prometheus access

The metrics port asks for no login, so the chart closes it with a NetworkPolicy. Name who may read it in the values:

```yaml
metrics:
  allowFrom:
    - namespaceSelector: {matchLabels: {kubernetes.io/metadata.name: monitoring}}
```

This needs a network plugin that enforces NetworkPolicy.

### Suggested alerts

| Condition | Meaning |
|---|---|
| `veyra_clusters{status=~"disconnected\|unreachable"} > 0` for 5 minutes | A cluster is cut off |
| `veyra_environments{status="waiting_capacity"} > 0` for 30 minutes | The cluster has too few places |
| `veyra_queue_jobs{status="queued"}` keeps rising | Workers are down or overloaded |
| `veyra_queue_jobs{status="failed"} > 0` | Some work gave up. See the worker's log |

Logs are JSON on stdout. `correlation_id` is the same for one request, from the API to the worker, and appears as the `X-Request-Id` header in the API's answers. **Activity** in the dashboard records who changed what, including signing in and refused permissions.

### Sending Activity elsewhere

Set `AUDIT_EXPORT_URL` and `AUDIT_EXPORT_SECRET` on the worker to opt in. Set both or neither. The URL must use HTTPS and resolve only to public internet addresses; redirects are not followed. The worker sends each audit event as a signed JSON POST. `x-veyra-signature-256` is `sha256=` plus the HMAC-SHA256 of the exact request body, and `x-veyra-delivery` is a stable event ID for receiver-side deduplication. The body contains the event time, organization, actor, action, resource type and ID, plus an `alert` boolean; it excludes audit metadata, which can contain sensitive details. Security-sensitive events set `alert` to `true`, including cluster enrollment, rotation and revocation.

Failed deliveries are retained and retried with increasing delays; errors appear in worker logs and `audit_export_events.last_error`. Successful deliveries are kept for seven days for troubleshooting, then removed. With export disabled, new events are not queued. A receiver should use `x-veyra-delivery` as an idempotency key because a network failure after acceptance can cause a retry.

## Backup

Two things, kept **apart**:

1. The PostgreSQL database, for example with a scheduled `pg_dump "$DATABASE_URL" > veyra.sql`
2. `MASTER_KEY`

Without `MASTER_KEY` the database can be restored, but none of the secrets in it can be read. Data inside environments is not backed up.

### Restoring

The order matters: the API must hear from the agents before the scheduler ends environments whose time was up according to the backup.

1. Stop all three:
   ```sh
   kubectl scale deploy/veyra-api deploy/veyra-worker deploy/veyra-scheduler --replicas=0
   ```
2. Restore into an empty database with the owner's login, and set the `MASTER_KEY` that was in use when the backup was made. On a new server, first create the three [logins](#database-logins).
   ```sh
   psql -v ON_ERROR_STOP=1 "$OWNER_DATABASE_URL" < veyra.sql
   ```
   Then run the [migration](#migrating), which also gives the logins their permissions.
3. Start **only the API**:
   ```sh
   kubectl scale deploy/veyra-api --replicas=2
   ```
4. Open **Clusters**, and wait until every agent cluster is connected again.
5. Then start the others:
   ```sh
   kubectl scale deploy/veyra-worker --replicas=2
   kubectl scale deploy/veyra-scheduler --replicas=1
   ```

### After restoring

Agents keep their own record of what they run. Veyra uses it to catch up with what the backup lacks:

| Situation | What happens | What you do |
|---|---|---|
| The environment is in the backup and still in the cluster | Goes on as usual, with the later of the two time limits | Click **Redeploy** if its version in the dashboard looks old |
| The environment was **made after the backup** | Keeps running, and its namespace is set aside. Never deleted by itself | Open **Namespaces for previews**. Rescue its data if needed, then click **Clean** |
| The environment was **deleted after the backup** | Comes back as `health_check_failed`, with the note "no longer in the cluster" | Delete it again. Redeploying makes it with an empty database |
| The cluster was **registered after the backup** | Its agent is not recognized | Register it again, or restore a newer backup |
| The agent was **paired again after the backup** | The agent is refused | Make a **New token** on the cluster's page |
| People, roles, blueprints and secrets changed after the backup | Are as they were at the backup | Make the changes again |

This needs agent 0.3.1 or newer. With an older one, the first deployment after a restore may be refused with "generation … is not newer".

**Direct clusters differ:** environments made after the backup are **deleted with their data**, ten minutes after they were made at the earliest.

## Replacing `MASTER_KEY`

Do this if the key may have leaked, or from time to time.

1. **Back up** the database and the current key.
2. Make a new key with `openssl rand -base64 32`.
3. In the Secret, set `MASTER_KEY` to the **new** key and `MASTER_KEY_PREVIOUS` to the **old** one.
4. Restart all three, and wait until no old Pod is left:
   ```sh
   kubectl rollout restart deploy/veyra-api deploy/veyra-worker deploy/veyra-scheduler
   kubectl rollout status deploy/veyra-api
   kubectl rollout status deploy/veyra-worker
   kubectl rollout status deploy/veyra-scheduler
   ```
5. Write all secrets again with the new key:
   ```sh
   kubectl exec deploy/veyra-api -- veyra-api rotate-key
   ```
   It says how many secrets each table had. You can repeat it at any time.
6. If it ends with `Everything uses the new key`, run it once more. Every `renewed` number must be 0.
7. Remove `MASTER_KEY_PREVIOUS` from the Secret, and restart all three.

The scheduler has no key. With `keySecretProviderClass`, the keys are files named `MASTER_KEY` and `MASTER_KEY_PREVIOUS` from your Secrets Store CSI provider, and change there instead of in the Secret. Processes read them when they start.

During step 4, old Pods cannot yet read secrets that new ones write. Work that runs into this is tried again by itself, but choose a quiet moment.

If a line says `unreadable`, that value fits neither key and was left as it is. **Do not throw away the old key.** Check whether it was the right one.

Replacing the key does not take back secrets that someone already read. If the key **and** the database leaked, replace those secrets at their source too. Old backups still need the old key.

## Database logins

Each process has a PostgreSQL login that reaches no further than its job. None owns the tables, and none can change or delete Activity.

| Login | Cannot |
|---|---|
| `veyra_api` | Change the schema, or read what is waiting to be exported |
| `veyra_worker` | Read people, sessions or tokens |
| `veyra_scheduler` | Read people, sessions, tokens or stored secrets |

Create them once, each with its own password:

```sql
CREATE ROLE veyra_api LOGIN PASSWORD '…';
CREATE ROLE veyra_worker LOGIN PASSWORD '…';
CREATE ROLE veyra_scheduler LOGIN PASSWORD '…';
```

### Migrating

In the chart, processes do not change the schema. Run this with the **owner's** login before installing, before every upgrade and after a restore. `$digest` is the image you are about to install.

```sh
kubectl create secret generic veyra-migration --from-literal=DATABASE_URL='postgres://OWNER:PASSWORD@HOST:5432/DATABASE'
kubectl apply -f - <<EOF
apiVersion: batch/v1
kind: Job
metadata: {name: veyra-migrate}
spec:
  backoffLimit: 0
  template:
    spec:
      restartPolicy: Never
      automountServiceAccountToken: false
      containers:
        - name: migrate
          image: ghcr.io/ihyamarsdev/veyra@$digest
          command: [veyra-api, migrate, --grant]
          env: [{name: DATABASE_URL, valueFrom: {secretKeyRef: {name: veyra-migration, key: DATABASE_URL}}}]
EOF
kubectl wait --for=condition=Complete job/veyra-migrate --timeout=5m
kubectl delete job/veyra-migrate secret/veyra-migration
```

It can be repeated. If it was forgotten, new Pods stop with `run veyra-api migrate --grant` in their log while the old ones keep running. The Docker installer does all this by itself.

## Upgrading

1. Back up the database.
2. Prepare the [component Secrets and verified image digest](configuration.md#installing). For direct mode, apply the new [cluster access manifest](clusters.md#direct-clusters) first. Ensure an administrator can sign in with MFA. [Migrate the database](#migrating), then run `helm upgrade` with the new `image.digest`.
3. Then upgrade the [agents](clusters.md#upgrading-the-agent).

There are no migrations backwards. To return to an older version, restore the backup.

## Checking libraries

```sh
node scripts/check-dependencies.mjs
```

Looks up every Rust and frontend library in the vulnerability list of [osv.dev](https://osv.dev). It only sends the names and versions of public libraries. It fails if one is vulnerable; `note` means that a library is merely no longer maintained.

`.github/workflows/dependencies.yml` runs it every Monday and whenever the libraries change. The containers' base images are [scanned at every release](ci.md#image-supply-chain).

`.github/workflows/security.yml` tests isolation, admission, the agent and restoring a backup on a throwaway cluster every Monday, as `scripts/e2e.sh` does on your computer.

## What cleans itself up

| Data | Kept for |
|---|---|
| Browser sessions | 12 hours |
| Terminal tokens | 30 days |
| Idempotency keys | 1 day |
| Finished work in the queue | 7 days |
| Orders to agents, records of GitHub webhooks | 30 days |
| Activity, history of environments, versions of blueprints | Never deleted |

## Solving problems

### Environments

| Symptom | Likely cause | What to do |
|---|---|---|
| Long in `waiting_capacity` | Every place is taken, or the agent was just upgraded | Look at **Namespaces for previews**. Delete what nobody uses, or add places |
| `provision_failed`, naming an image | The tag was not pushed, or the repository is not listed | Check the push, and **Clusters → Registries** |
| `deploy_failed` at a migration job | Its command failed | Read the job's log, fix it, then **Retry** |
| `deploy_failed`, a container is not ready | A wrong port or health path, or a missing variable | Read the service's log |
| "its services need more than any namespace of this cluster allows" | The limits of all services add up to more than the quota | Lower `resources` in the blueprint, or raise the [quota](clusters.md#cpu-and-memory-quota) of a namespace |
| A container is refused for running as root | The image does not give its user as a number | Set `run_as_user` |
| `ready`, but the address does not open | DNS, VPN or certificate | Try from the right network, then run **Verify** on the cluster |
| The application cannot call an outside service | Outgoing traffic is blocked | Add the destination to `network.egressCidrs` in the agent's chart |
| A changed variable has no effect | It was not deployed again | **Redeploy**, not Retry |

### Clusters

| Symptom | What to do |
|---|---|
| The agent never connects | Read its log. Usually the cluster cannot reach `veyra.url`, or the token has expired. Make a **New token** |
| **Disconnected** | Check the agent's Pod in the namespace `veyra` |
| Verification fails | Every check shows its reason and advice. Fix it, then **Verify** |
| A namespace is **Set aside** | Cleaning it failed. Read why, then **Clean again** |
| A namespace holds an environment that "Veyra does not know" | Usually after [restoring a backup](#after-restoring). Rescue its contents if needed, then **Clean** |
| A namespace says **Could not add** | Read why, then **Try again** |
| A cluster is gone for good | Its environments stay in `deleting`, and it cannot be disconnected. The dashboard has no way out yet |

### Signing in and the rest

| Symptom | Likely cause |
|---|---|
| "cross-origin request refused" | Veyra was opened at another address than `PUBLIC_URL` |
| "too many attempts for this account" | 10 wrong attempts. Wait 15 minutes |
| Everyone hits the request limit together | `TRUST_PROXY` is off, so that everyone seems to come from one address |
| 2FA codes are always wrong | The phone's clock is off |
| A notification is "not on the public internet" | It goes to an internal address. See `PRIVATE_WEBHOOKS` |
