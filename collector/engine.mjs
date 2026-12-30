import { now, rows, listing, detail, complete, indiaFacet } from './boards.mjs'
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
  }

  accept(target, json, seen, etag) {
    const name = target.source+':'+target.board
    const old = this.board(name)
    const batch = rows(target,json,seen,!old?.ok)
    for (const row of batch) {
      const payload = JSON.stringify(row)
      if (size(payload) > MAX_ROW) continue
      this.sql.exec("INSERT OR IGNORE INTO jobs VALUES(?,?,?,?,?,?,?)",
        name+':'+row.id, seen, detail(row) ? 'detail' : 'ready', 0, 0, row.rank, payload)
    }
    if (!old?.ok || old.issue || old.etag !== etag) {
      this.sql.exec('INSERT OR REPLACE INTO boards VALUES(?,1,0,?,0)',name,etag)
    }
    return batch.length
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
    }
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
