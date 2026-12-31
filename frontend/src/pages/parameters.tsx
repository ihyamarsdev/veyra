import { KeyRound, Pencil, Plus, SlidersHorizontal, Trash2 } from 'lucide-react'
import { useState } from 'react'
import type { Blueprint } from '../api'
import type { Parameter } from '../spec'
import { Act, Button, Chip, Empty, Form, Row, Rows, Sheet, Tags, Text, Toggle, useFields } from '../ui'
import { saving } from './service'

/** What a blueprint asks for every new environment, and the form to change it. */
export function Parameters({ blueprint, editable }: { blueprint: Blueprint; editable: boolean }) {
  const all = blueprint.draft.parameters ?? []
  const add = editable && <Sheet title="New parameter" trigger={<Button small icon={Plus}>Add parameter</Button>}><ParameterForm blueprint={blueprint} index={null} /></Sheet>
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="max-w-2xl text-quiet">Asked whenever an environment is made. A variable uses one as <code className="text-xs">{'${{ parameters.NAME }}'}</code>. Without a default, a value must be given.</p>
        {all.length > 0 && add}
      </div>
      <div className="panel">
        {all.length ? <Rows>{all.map((p, i) => (
          <Row key={p.name} end={editable && <>
            <Sheet title={`Change ${p.name}`} trigger={<Button small look="ghost" icon={Pencil} aria-label={`Change ${p.name}`} title="Change" />}><ParameterForm blueprint={blueprint} index={i} /></Sheet>
            <Act small look="ghost" icon={Trash2} aria-label={`Remove ${p.name}`} title="Remove" request={saving(blueprint, { ...blueprint.draft, parameters: all.filter((_, n) => n !== i) })} success="Draft saved" />
          </>}>
            <p className="flex flex-wrap items-center gap-2 font-medium"><code className="text-sm">{p.name}</code>{describe(p).map((d) => <Chip key={d}>{d}</Chip>)}</p>
            {p.description && <p className="text-quiet">{p.description}</p>}
          </Row>))}</Rows>
          : <Empty icon={SlidersHorizontal} title="No parameters" action={add}>Every environment of this blueprint starts the same. Add a parameter for what should be chosen each time, such as a log level or a test account.</Empty>}
      </div>
    </div>
  )
}

const describe = (p: Parameter) => [
  p.secret ? 'Secret' : p.default !== undefined ? `Default ${p.default || '(empty)'}` : 'Required',
  ...(p.choices?.length ? [`One of ${p.choices.join(', ')}`] : []),
]

function ParameterForm({ blueprint, index }: { blueprint: Blueprint; index: number | null }) {
  // The draft as it was when the form opened: saving fails if someone else saved since.
  const [b] = useState(blueprint)
  const all = b.draft.parameters ?? []
  const old = index === null ? undefined : all[index]
  const [v, bind] = useFields({ name: old?.name ?? '', description: old?.description ?? '', secret: old?.secret ?? false, required: old ? old.default === undefined : false, default: old?.default ?? '', choices: old?.choices ?? [] })
  const made: Parameter = {
    name: v.name.trim(), description: v.description.trim() || undefined, secret: v.secret || undefined,
    default: v.secret || v.required ? undefined : v.default, choices: !v.secret && v.choices.length ? v.choices : undefined,
  }
  const next = index === null ? [...all, made] : all.map((p, i) => (i === index ? made : p))
  return (
    <Form request={saving(b, { ...b.draft, parameters: next })} submit={index === null ? 'Add parameter' : 'Save to draft'} success="Draft saved">
      <Text label="Name" autoFocus placeholder="LOG_LEVEL" hint="Letters, digits and underscores. Variables refer to it by this name." {...bind('name')} />
      <Text label="Description" optional placeholder="How much the application writes to its log" {...bind('description')} />
      <Toggle label="Secret" hint="Encrypted and never shown again. Has no default and no choices." {...bind('secret')} />
      {!v.secret && <>
        <Tags label="Choices" optional placeholder="debug, info, warn" hint="Only these values are allowed. Leave empty for any text." {...bind('choices')} />
        <Toggle label="Required" hint="Has no default, so a value must be given for every new environment." {...bind('required')} />
        {!v.required && <Text label="Default" optional hint={v.choices.length ? 'One of the choices.' : 'Used when no value is given. May be empty.'} {...bind('default')} />}
      </>}
      {v.secret && <p className="flex gap-2 rounded-lg bg-raise px-3.5 py-2.5 text-quiet"><KeyRound size={15} className="mt-0.5 shrink-0" />Whoever makes an environment must give this value.</p>}
    </Form>
  )
}
