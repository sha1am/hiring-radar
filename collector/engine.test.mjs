import assert from 'node:assert/strict'
import { test } from 'node:test'
import { readFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { targets, dueBoards, rows, complete, now, WEEK } from './boards.mjs'
import { Engine } from './engine.mjs'

function database() {
  const db = new DatabaseSync(':memory:')
  return { exec(sql,...params) {
    const data = db.prepare(sql).all(...params)
    return {toArray:()=>data,one:()=>data[0]}
  } }
}
const board = {source:'greenhouse',board:'demo'}
const at = now()
const job = {id:42,title:'Software Engineer II',location:{name:'Pune, India'},first_published:new Date().toISOString()}

test('rotation covers every configured board with headroom for detail and delivery',()=>{
  const files = Object.fromEntries(['greenhouse','ashby','lever','smartrecruiters','workday'].map(name=>
    [name,readFileSync(new URL('../companies/'+name+'.txt',import.meta.url),'utf8')]))
  const boards=targets(files)
  assert.ok(boards.length>100)
  for (let i=0;i<420;i++) {
    const expected = boards.filter(t=>i%t.every===t.offset)
    const actual = [0,1,2,3].flatMap(n=>{
      const group=dueBoards(boards,4*i+n)
      assert.ok(group.length<=8)
      return group
    })
    assert.deepEqual(new Set(actual), new Set(expected))
  }
  for (const t of boards) assert.ok(t.offset<t.every && t.every<=10)
})

test('rejects stale, non-India, unlisted, private and unsafe inputs',()=>{
  const jobs=[job,null,{...job,id:22,location:{name:'London, UK'}},
    {...job,id:33,first_published:new Date((at-WEEK-1)*1000).toISOString()}]
  assert.equal(rows(board,{jobs},at,true).length,1)
  assert.equal(rows({source:'ashby'},{jobs:[{...job,isListed:false}]},at,true).length,0)
  assert.equal(rows({source:'workday'},{jobPostings:[{...job,externalPath:'https://example.org'}]},at,true).length,0)
  assert.equal(complete({source:'smartrecruiters',id:'123'},{id:'123',active:true,visibility:'PRIVATE'}),false)
  assert.equal(complete({source:'smartrecruiters',id:'123'},{id:'123',active:false,visibility:'PUBLIC'}),false)
  const row={source:'oracle',id:'20'}
  assert.ok(complete(row,{Id:'20',PrimaryLocationCountry:'IN',InternalQualificationsStr:'internal'}))
  assert.ok(!('InternalQualificationsStr' in row.job))
})

test('preserves first sighting, retries cold receiver and never forwards its key to public sources',async t=>{
  const db=database()
  const e=new Engine(db)
  e.accept(board,{jobs:[job,job]},at-200,null)
  e.accept(board,{jobs:[job]},at,null)
  const queue=e.pending('detail',5,at)
  assert.equal(queue.length,1)
  assert.equal(queue[0].seen,at-200)
  const inbox='https://app.test/collect'
  let attempts=0
  t.mock.method(globalThis,'fetch',async (url,init)=>{
    if (url===inbox) {
      assert.equal(init.redirect,'manual')
      assert.equal(init.headers.Authorization,'Bearer example')
      const payload=JSON.parse(init.body)
      assert.equal(payload[0].seen,at-200)
      assert.equal(payload[0].baseline,true)
      assert.equal(payload[0].job.content,'C++')
      return new Response(null,{status:++attempts===1?503:204})
    }
    assert.ok(url.endsWith('/demo/jobs/42'))
    assert.equal(init.headers.Authorization,undefined)
    return Response.json({...job,content:'C++'})
  })
  await e.enrich(queue[0])
  assert.equal((await e.deliver('example',inbox)).sent,0)
  const restarted=new Engine(db)
  assert.equal((await restarted.deliver('example',inbox)).sent,1)
  restarted.accept(board,{jobs:[job]},at,null)
  assert.equal((await restarted.deliver('example',inbox)).sent,0)
  assert.equal(attempts,2)
})

test('server-directed pauses survive restarts and other employers keep running', async t=>{
  const db=database()
  const e=new Engine(db)
  t.mock.method(globalThis,'fetch',async url=>url.includes('demo') ? new Response(null,{status:429,headers:{'Retry-After':'7200'}}) : Response.json({jobs:[]}))
  assert.equal(await e.scan(board),'error')
  assert.ok(e.board('greenhouse:demo').retry>=at+7200)
  assert.equal(await new Engine(db).scan(board),'paused')
  assert.equal(await e.scan({...board,board:'other'}),'ok')
})

test('Workday learns per-site India filters, then falls back if rejected', async t=>{
  const db=database()
  const target={source:'workday', board:'demo:wd1:Jobs'}
  const requests=[]
  const data={jobPostings:[],facets:[{facetParameter:'locationMainGroup',values:[
    {facetParameter:'jobFamily',values:[{descriptor:'India',id:'wrong'}]},
    {facetParameter:'locationHierarchy1',values:[
      {descriptor:'Singapore',id:'other'},{descriptor:'India',id:'india-key'}]}
  ]}]}
  t.mock.method(globalThis,'fetch',async (_,init)=>{
    requests.push(JSON.parse(init.body).appliedFacets)
    return requests.length===3 ? new Response(null,{status:422}) : Response.json(data)
  })
  assert.equal(await new Engine(db).scan(target),'ok')
  const e = new Engine(db)
  assert.equal(await e.scan({...target,board:'other:wd1:Jobs'}),'ok')
  assert.equal(await e.scan(target),'error')
  db.exec('UPDATE boards SET retry=0')
  assert.equal(await e.scan(target),'ok')
  assert.equal(await e.scan(target),'ok')
  assert.deepEqual(requests,[{},{},{locationHierarchy1:['india-key']},{},{}])
})

test('private report merges first page and sample without job descriptions or duplicate rows',async t=>{
  const db=database()
  const e=new Engine(db)
  const site={source:'workday',board:'demo:wd5:Jobs',every:7}
  const posting={externalPath:'/job/Pune/Software-Engineer_R42',title:'Software Engineer II',postedOn:'Today',
    locationsText:'Pune, India',bulletFields:['R42'],jobDescription:'private-marker'}
  e.accept(site,{jobPostings:[posting]},at-30,null)
  let report
  const inbox='https://app.test/internal/coverage'
  t.mock.method(globalThis,'fetch',async (url,init)=>{
    if (url===inbox) {
      assert.equal(init.redirect,'manual')
      assert.equal(init.headers.Authorization,'Bearer test-secret')
      assert.ok(!init.body.includes('private-marker'))
      assert.ok(!init.body.includes('test-secret'))
      report=JSON.parse(init.body)
      return new Response(null,{status:204})
    }
    assert.equal(JSON.parse(init.body).offset,20)
    assert.equal(init.headers.Authorization,undefined)
    return Response.json({jobPostings:[posting,{...posting,externalPath:'/job/Delhi/R22',bulletFields:['R22']}]})
  })
  assert.equal(await e.sample(site),'ok')
  const sent=await e.report('test-secret',inbox,[site],{'workday:demo:wd5:Jobs':{attempts:2,success:at}},
    {waiting:2,lastDelivery:null,deliveryStatus:0,samples:1},0,0)
  assert.equal(sent.status,204)
  assert.equal(report.jobs.length,2)
  assert.equal(report.health.boards[0].pending,2)
  const old=report.jobs.find(row=>row.external==='demo:R42')
  assert.equal(old.front,at-30)
  assert.ok(old.sample>=at)
  const extra=report.jobs.find(row=>row.external==='demo:R22')
  assert.equal(extra.front,null)
  assert.equal(extra.phase,'detail')
  e.pause('workday:demo:wd5:Jobs',{status:429},at)
  assert.equal(await e.sample(site),'paused')
})

test('title exclusions are traceable and expired observations fall out of reports',async t=>{
  const e=new Engine(database())
  e.accept(board,{jobs:[{...job,title:'Payroll specialist'},{...job,id:84}]},at,null)
  e.accept(board,{jobs:[{...job,id:21,first_published:null}]},at-WEEK-5,null)
  let report
  t.mock.method(globalThis,'fetch',async (_,init)=>{
    report=JSON.parse(init.body)
    return new Response(null,{status:503})
  })
  const result=await e.report('secret','https://app.test/coverage',[board],{},
    {waiting:1,lastDelivery:null,deliveryStatus:0},0,0)
  assert.equal(result.status,503)
  assert.equal(report.jobs.length,2)
  assert.equal(report.jobs.find(j=>j.external==='demo:42').phase,'title')
  assert.equal(report.jobs.find(j=>j.external==='demo:84').phase,'detail')
})
