import { KeyRound, Lock, Plus, X } from 'lucide-react'
import { useGet, type Variable } from '../api'
import { Button, Confirm, Empty, Form, Loaded, Panel, Row, Rows, Sheet, Text, Toggle, useFields } from '../ui'

function SetVariable({ path, known }: { path: string; known?: Variable }) {
  const [v, bind] = useFields({ key: known?.key ?? '', value: known?.value ?? '', secret: known?.secret ?? false })
  return (
    <Form request={['PUT', `${path}/${encodeURIComponent(v.key)}`, { value: v.value, secret: v.secret }]} submit="Save variable" success={`${v.key} saved`}>
      {!known && <Text label="Name" autoFocus placeholder="DATABASE_URL" {...bind('key')} />}
      <Text label="Value" optional area {...bind('value')} />
      <Toggle label="Secret" hint="Encrypted, and never shown again." {...bind('secret')} />
    </Form>
  )
}

export function Variables({ path, note }: { path: string; note: string }) {
  const list = useGet<Variable[]>(path)
  const add = <Sheet title="Add variable" trigger={<Button small icon={Plus}>Add variable</Button>}><SetVariable path={path} /></Sheet>
  return (
    <Panel flush title="Variables" action={add}>
      <p className="border-b border-line px-5 py-3 text-quiet">{note}</p>
      <Loaded query={list} empty={<Empty icon={KeyRound} title="No variables yet" />}>{(rows) => <Rows>{rows.map((v) => (
        <Row key={v.key} end={<><Sheet title={`Change ${v.key}`} trigger={<Button small>Change</Button>}><SetVariable path={path} known={v} /></Sheet>
          <Confirm small look="ghost" icon={X} aria-label={`Remove ${v.key}`} request={['DELETE', `${path}/${v.key}`]} success={`${v.key} removed`} title={`Remove ${v.key}?`} text="Takes effect on the next deployment." action="Remove variable" /></>}>
          <p className="font-mono text-[13px] font-medium break-all">{v.key}</p>
          <p className="mt-0.5 flex items-center gap-1.5 font-mono text-xs break-all text-quiet">{v.secret ? <><Lock size={12} />Hidden</> : v.value}</p>
        </Row>))}</Rows>}</Loaded>
    </Panel>
  )
}
