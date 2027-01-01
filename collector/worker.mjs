import { DurableObject } from 'cloudflare:workers'
import { now, WEEK, dueBoards } from './boards.mjs'
import { Engine, runLimited } from './engine.mjs'
import boards from './targets.mjs'

const inbox = 'https://hiring-radar-19mh.onrender.com/internal/collector'
const interval = 15_000

export class Collector extends DurableObject {
  constructor(ctx,env) {
    super(ctx,env)
    this.engine = new Engine(ctx.storage.sql)
  }

  async token() {
    const db = this.ctx.storage
    let token = await db.get('key')
    if (!token) {
      token = crypto.randomUUID() + crypto.randomUUID()
      await db.put('key',token)
    }
    return token
  }

  // A daily quota reset or an exhausted alarm retry must not require a visit
  // to /healthz. Never postpone an existing alarm or start a second scan.
  async ensureAlarm() {
    const db = this.ctx.storage
    if (await db.getAlarm() === null && !this.running) await db.setAlarm(Date.now()+2000)
  }

  async fetch() {
    const db = this.ctx.storage
    await this.ensureAlarm()
    const sha = await crypto.subtle.digest('SHA-256',new TextEncoder().encode(await this.token()))
    const fingerprint = Array.from(new Uint8Array(sha),x=>x.toString(16).padStart(2,'0')).join('')
    return Response.json({fingerprint, next:await db.getAlarm(), ...(await db.get('stats'))},
      {headers:{'Cache-Control':'no-store'}})
  }

  async alarm() {
    this.running = true
    const db = this.ctx.storage
    const start = Date.now()
    // Set the next alarm before network I/O so one failure cannot cancel scheduling.
    try {
      await db.setAlarm(start+interval)
      const prior = await db.get('stats') || {}
      const tick = prior.tick || 0
      const due = dueBoards(boards,tick)
      const stats = {tick:tick+1, started:now(), targets:boards.length, checked:0, failed:0, paused:0,
        delivered:prior.delivered || 0, lastDelivery:prior.lastDelivery || null,
        deliveryStatus:prior.deliveryStatus || 0, nextDelivery:prior.nextDelivery || 0}
      db.sql.exec('DELETE FROM jobs WHERE seen<=?',now()-WEEK)
      this.engine.failure = null
      await runLimited(due,3,async t=>{
        const result = await this.engine.scan(t)
        stats[result === 'ok' ? 'checked' : result === 'error' ? 'failed' : 'paused']++
      })
      stats.problem = this.engine.failure
      const pending = this.engine.pending('detail',12,now())
      // Avoid concurrent requests to the same employer.
      const active = new Set()
      const unique = pending.filter(item=>{
        const {source,board} = JSON.parse(item.payload)
        const name = source+':'+board
        if (active.has(name)) return false
        active.add(name)
        return true
      })
      await runLimited(unique.slice(0,3),3,item=>this.engine.enrich(item))
      if (now() >= stats.nextDelivery) {
        const {status,sent} = await this.engine.deliver(await this.token(),inbox)
        if (status) {
          stats.deliveryStatus = status
          stats.nextDelivery = status === 204 ? 0 : now()+90
          if (sent) stats.lastDelivery = now()
          stats.delivered += sent
        }
      }
      // Compute the board summary from one scan so diagnostic reads stay cheap.
      stats.coverage = db.sql.exec("SELECT substr(name,1,instr(name,':')-1) AS source,count(*) AS total,sum(ok) AS reached,sum(issue!=0) AS errors FROM boards GROUP BY source").toArray()
      stats.boards = {total:0,reached:0,errors:0}
      for (const group of stats.coverage) {
        for (const key of Object.keys(stats.boards)) stats.boards[key] += group[key]
      }
      stats.issues = stats.boards.errors ?
        db.sql.exec('SELECT issue, count(*) AS n FROM boards WHERE issue!=0 GROUP BY issue LIMIT 8').toArray() : []
      stats.indiaFilters = db.sql.exec('SELECT count(*) AS n FROM scopes WHERE facets IS NOT NULL AND expires>?',now()).one().n
      stats.waiting = db.sql.exec("SELECT count(*) AS n FROM jobs WHERE phase IN ('detail','ready')").one().n
      stats.completed = now()
      await db.put('stats',stats)
    } finally {
      this.running = false
    }
  }
}

export default {
  async scheduled(_event, env) {
    await env.COLLECTOR.getByName('india').ensureAlarm()
  },
  async fetch(request, env) {
    if (request.method !== 'GET' || new URL(request.url).pathname !== '/healthz') return new Response(null,{status:404})
    return env.COLLECTOR.getByName('india').fetch(request)
  }
}
