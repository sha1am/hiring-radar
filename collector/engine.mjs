import { now, rows, listing, detail, complete, indiaFacet, evidence, WEEK } from './boards.mjs'
const encoder = new TextEncoder()
const size = s => encoder.encode(s).length
const MAX_ROW = 120_000

// A single object owns the queue. No second writer touches the dashboard database.
export class Engine {
  constructor(sql) {
    this.sql = sql
    sql.exec('CREATE TABLE IF NOT EXISTS boards (name TEXT PRIMARY KEY, ok INTEGER DEFAULT 0, retry INTEGER DEFAULT 0, etag TEXT, issue INTEGER DEFAULT 0)')
    sql.exec('CREATE TABLE IF NOT EXISTS scopes (name TEXT PRIMARY KEY, facets TEXT, expires INTEGER)')
    sql.exec('CREATE TABLE IF NOT EXISTS jobs (key TEXT PRIMARY KEY, seen INTEGER, phase TEXT, retry INTEGER, attempts INTEGER, priority INTEGER, payload TEXT)')
    sql.exec('CREATE INDEX IF NOT EXISTS pending ON jobs(phase,retry)')
    sql.exec('CREATE INDEX IF NOT EXISTS expiry ON jobs(seen)')
    sql.exec('CREATE TABLE IF NOT EXISTS observations (key TEXT PRIMARY KEY, name TEXT, data TEXT, seen INTEGER, front INTEGER, sample INTEGER, fallback TEXT, changed INTEGER, expires INTEGER)')
    sql.exec('CREATE INDEX IF NOT EXISTS observed ON observations(expires)')
    sql.exec('CREATE INDEX IF NOT EXISTS changes ON observations(changed)')
  }

  accept(target, json, seen, etag, sample=false) {
    const name = target.source+':'+target.board
    const old = this.board(name)
    const batch = rows(target,json,seen,!old?.ok,item=>{
      const key=name+':'+item.id
      const data=JSON.stringify(evidence(item))
      this.sql.exec(`INSERT INTO observations VALUES(?,?,?,?,?,?,?,?,?)
        ON CONFLICT(key) DO UPDATE SET front=coalesce(front,excluded.front),
        sample=coalesce(sample,excluded.sample),changed=excluded.changed
        WHERE (front IS NULL AND excluded.front IS NOT NULL) OR (sample IS NULL AND excluded.sample IS NOT NULL)`,
        key,name,data,seen,sample ? null : seen,sample ? seen : null,item.keep?'skipped':'title',seen,
        Math.min(seen,item.posted ?? seen)+WEEK)
    })
    for (const row of batch) {
      if (sample) row.sample=true
      const payload = JSON.stringify(row)
      if (size(payload) > MAX_ROW) continue
      this.sql.exec("INSERT OR IGNORE INTO jobs VALUES(?,?,?,?,?,?,?)",
        name+':'+row.id, seen, detail(row) ? 'detail' : 'ready', 0, 0, row.rank, payload)
    }
    if (!sample && (!old?.ok || old.issue || old.etag !== etag)) {
      this.sql.exec('INSERT OR REPLACE INTO boards VALUES(?,1,0,?,0)',name,etag)
    }
    return batch.length
  }

  // A rotating second page is an independent check of first-page coverage.
  // Only sample healthy paginated boards and honor the normal cooldown.
  async sample(target) {
    const name=target.source+':'+target.board
    const state=this.board(name)
    if (!state?.ok || state.issue || state.retry>now()) return 'paused'
    const scope=this.sql.exec('SELECT facets FROM scopes WHERE name=? AND expires>?',name,now()).toArray()[0]
    let [url,body]=listing(target,scope?.facets ? JSON.parse(scope.facets) : undefined)
    if (body) body.offset=20
    else if (['smartrecruiters','oracle','amazon'].includes(target.source)) {
      url=url.replace('offset=0','offset='+(target.source==='amazon'?50:100))
    } else return 'paused'
    try {
      const {data}=await retrieve(url,body)
      this.accept(target,data,now(),null,true)
      return 'ok'
    } catch (error) {
      if (error.status===429 || error.status===403) this.pause(name,error,now())
      return 'error'
    }
  }

  board(name) {
    return this.sql.exec('SELECT * FROM boards WHERE name=?',name).toArray()[0]
  }

  pause(name, error, time) {
    const status = error.status || 0
    const delay = status === 429 ? 1800 : status === 403 || status === 404 ? 3600 : 180
    const retry = Math.max(time + delay, error.retry || 0)
    this.sql.exec('INSERT INTO boards(name,retry,issue) VALUES(?,?,?) ON CONFLICT(name) DO UPDATE SET retry=excluded.retry,issue=excluded.issue',name,retry,status || -1)
    return retry
  }

  pending(phase, limit, at) {
    return this.sql.exec('SELECT * FROM jobs WHERE phase=? AND retry<=? ORDER BY seen DESC,priority DESC,key LIMIT ?',phase,at,limit).toArray()
  }

  async scan(target) {
    const name = target.source+':'+target.board
    const old = this.board(name)
    if (old?.retry > now()) return 'paused'
    const workday = target.source === 'workday'
    const scope = workday && this.sql.exec('SELECT * FROM scopes WHERE name=? AND expires>?',name,now()).toArray()[0]
    const focused = !!scope?.facets
    try {
      const [url, body] = listing(target,focused ? JSON.parse(scope.facets) : undefined)
      const {data, etag} = await retrieve(url,body,body ? null : old?.etag)
      if (data === undefined) {
        if (old?.issue) this.sql.exec('UPDATE boards SET retry=0,issue=0 WHERE name=?',name)
      } else {
        this.accept(target,data,now(),body ? null : etag)
        if (workday && !scope) {
          const facets = indiaFacet(data.facets)
          if (facets) this.sql.exec('INSERT OR REPLACE INTO scopes VALUES(?,?,?)',name,JSON.stringify(facets),now()+86400)
        }
      }
      return 'ok'
    } catch (error) {
      // Don't keep retrying a rejected filter. Continue with global results.
      if (focused && [400,404,422].includes(error.status)) {
        this.sql.exec('INSERT OR REPLACE INTO scopes VALUES(?,NULL,?)',name,now()+86400)
      }
      this.pause(name,error,now())
      if (!this.failure) this.failure = error.status ? 'HTTP '+error.status :
        error.message.includes('subrequests') ? 'request budget' : 'network or data error'
      return 'error'
    }
  }

  async enrich(item) {
    const row = JSON.parse(item.payload)
    const name = row.source+':'+row.board
    const until = this.board(name)?.retry
    if (until > now()) {
      this.sql.exec('UPDATE jobs SET retry=? WHERE key=?',until,item.key)
      return
    }
    try {
      const {data} = await retrieve(detail(row))
      const valid = complete(row,data)
      const value = JSON.stringify(row)
      if (valid && size(value) <= MAX_ROW) {
        this.sql.exec("UPDATE jobs SET phase='ready',payload=?,retry=0 WHERE key=?",value,item.key)
        this.sql.exec('UPDATE observations SET changed=? WHERE key=?',now(),item.key)
        return
      }
    } catch (error) {
      if (error.status !== 404 && error.status !== 410) {
        const retry = error.status === 429 ? this.pause(name,error,now())
          : now()+Math.min(21600,120*2**Math.min(item.attempts,8))
        this.sql.exec('UPDATE jobs SET attempts=attempts+1,retry=? WHERE key=?', retry,item.key)
        return
      }
    }
    this.finish([item],'skipped')
  }

  finish(batch,phase) {
    for (const item of batch) {
      this.sql.exec("UPDATE jobs SET phase=?,payload='' WHERE key=?", phase,item.key)
      this.sql.exec('UPDATE observations SET changed=? WHERE key=?',now(),item.key)
    }
  }

  async report(token,url,targets,checks,stats,from,cursor) {
    const at=now()
    this.sql.exec('DELETE FROM observations WHERE expires<=?',at)
    const pending=this.sql.exec(`SELECT o.name, count(*) AS n FROM jobs j JOIN observations o ON o.key=j.key
      WHERE j.phase IN ('ready','detail') GROUP BY o.name`).toArray()
    const backlog=new Map(pending.map(p=>[p.name,p.n]))
    const states=new Map(this.sql.exec('SELECT name,issue,retry FROM boards').toArray().map(b=>[b.name,b]))
    const boards=targets.map(({board,source,every})=>{
      const name=source+':'+board
      const {issue=0,retry=0}=states.get(name) || {}
      return {board,source,every,issue,retry,pending:backlog.get(name)||0,attempts:0,...checks[name]}
    })
    const oldest=this.sql.exec("SELECT min(seen) AS t FROM jobs WHERE phase='ready'").one().t
    const health={at,boards,oldest,waiting:stats.waiting,last_delivery:stats.lastDelivery,
      delivery_status:stats.deliveryStatus,samples:stats.samples||0}
    // Send changes first. A bounded sweep also replays older observations
    // after a Render snapshot restore, without sending any descriptions.
    const select=`SELECT o.rowid AS seq,o.data,o.seen,o.front,o.sample,coalesce(j.phase,o.fallback) AS phase
      FROM observations o LEFT JOIN jobs j ON o.key=j.key WHERE `
    const updates=this.sql.exec(select+'o.changed>=? ORDER BY o.changed DESC LIMIT 200',from).toArray()
    const sweep=this.sql.exec(select+'o.rowid>? ORDER BY o.rowid LIMIT 80',cursor).toArray()
    const unique=new Map([...updates,...sweep].map(row=>[row.seq,row]))
    const jobs=Array.from(unique.values(),({seq,data,...row})=>({...JSON.parse(data),...row}))
    try {
      const res=await fetch(url,{method:'POST',redirect:'manual',signal:AbortSignal.timeout(12000),
        headers:{Authorization:'Bearer '+token,'Content-Type':'application/json'},body:JSON.stringify({health,jobs})})
      await res.body?.cancel()
      return {status:res.status,at,cursor:sweep.length===80?sweep.at(-1).seq:0}
    } catch { return {status:-1} }
  }

  async deliver(token, url) {
    const batch = this.pending('ready',12,now())
    if (!batch.length) return {status:0, sent:0}
    try {
      const response = await fetch(url, {
        method:'POST', redirect:'manual', signal:AbortSignal.timeout(18000),
        headers:{'Authorization':'Bearer '+token,'Content-Type':'application/json'},
        body:'['+batch.map(r=>r.payload).join(',')+']'
      })
      await response.body?.cancel()
      if (response.status === 204) {
        this.finish(batch,'delivered')
        return {status:204,sent:batch.length}
      }
      return {status:response.status,sent:0}
    } catch { return {status:-1,sent:0} }
  }
}

async function retrieve(url, body, etag) {
  const headers = {accept:'application/json', 'accept-language':'en-US'}
  if (etag) headers['If-None-Match'] = etag
  if (body) headers['Content-Type'] = 'application/json'
  const res = await fetch(url, {headers,redirect:'manual',signal:AbortSignal.timeout(8000),
    method:body ? 'POST' : 'GET',body:body ? JSON.stringify(body) : undefined})
  if (res.status === 304 && etag) return {}
  if (!res.ok) {
    await res.body?.cancel()
    const raw = res.headers.get('Retry-After')
    const retry = raw && (/^\d+$/.test(raw) ? now()+Number(raw) : Date.parse(raw)/1000)
    throw Object.assign(new Error('Board unavailable'),{status:res.status,retry:Number.isFinite(retry) ? retry : 0})
  }
  const reader = res.body.getReader()
  const decoder = new TextDecoder()
  let bytes = 0, data = ''
  for (;;) {
    const {done,value} = await reader.read()
    if (done) break
    bytes += value.byteLength
    if (bytes > 9*1024*1024) {
      await reader.cancel()
      throw new Error('Payload too large')
    }
    data += decoder.decode(value,{stream:true})
  }
  return {data:JSON.parse(data+decoder.decode()),etag:res.headers.get('ETag')}
}

export async function runLimited(items, count, fn) {
  const queue = items.values()
  await Promise.all(Array.from({length:count}, async()=>{
    for (const item of queue) await fn(item)
  }))
}
