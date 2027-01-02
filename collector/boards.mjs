// Public employer data only. The private profile and matching rules stay in Rust.
export const WEEK = 7 * 86400
export const now = () => Math.floor(Date.now() / 1000)
const india = /\b(india|bengaluru|bangalore|pune|hyderabad|chennai|gurugram|gurgaon|mumbai|noida|delhi|kolkata|ahmedabad|chandigarh|kochi|coimbatore|kerala|karnataka|maharashtra|telangana|tamil nadu|multiple locations|\d+ locations)\b/i
const engineering = /engineer|developer|programmer|backend|back.end|embedded|software|firmware|systems?|architect|technical staff|\b(?:sde|swe|sre|devops|golang|rust)\w*\b|c\+\+/i
const priority = /\b(?:sde|swe|engineer|developer)[ –_-]*(?:ii|2)\b|golang|\b(?:go|rust)\b|c\+\+|embedded c/i
const oracle = 'https://eeho.fa.us2.oraclecloud.com/hcmRestApi/resources/latest'
const greenhouse = board => 'https://boards-api.greenhouse.io/v1/boards/' + board + '/jobs'
const smart = board => 'https://api.smartrecruiters.com/v1/companies/' + board + '/postings'
function workday(board) {
  const [tenant, dc, site] = board.split(':')
  return `https://${tenant}.${dc}.myworkdayjobs.com/wday/cxs/${tenant}/${site}`
}

export function targets(files) {
  const cadence = { greenhouse: 3, ashby: 5, lever: 3, smartrecruiters: 5, workday: 7 }
  const result = []
  for (const [source, text] of Object.entries(files)) {
    const entries = text.split('\n').map(s => s.split('#')[0].trim()).filter(Boolean)
    for (const [index, board] of [...new Set(entries)].entries()) {
      if (!/^[a-z0-9_-]+$/i.test(board) && !(source === 'workday' && /^[a-z0-9-]+:wd\d+:[a-z0-9_-]+$/i.test(board))) {
        throw new Error('Invalid board in ' + source)
      }
      const every = cadence[source]
      result.push({ source, board, every, offset: index % every })
    }
  }
  result.push({ source:'oracle', board:'india', every:4, offset:1 },
              { source:'amazon', board:'india', every:10, offset:2 })
  return result
}

// Spread each minute's boards over four alarms. Reserve three requests for
// descriptions and one for delivery even during the first scan.
export function dueBoards(boards,tick) {
  const minute = Math.floor(tick/4)
  return boards.filter(t=>minute % t.every === t.offset).filter((_,i)=>i%4===tick%4)
}

// Workday's country filter IDs are employer-specific. A global page of 20
// frequently fills up with US jobs before a new India opening can be seen.
export function indiaFacet(facets) {
  if (!Array.isArray(facets)) return
  const groups = facets.flatMap(g => g?.facetParameter === 'locationMainGroup' && Array.isArray(g.values)
    ? g.values : [g])
  for (const group of groups) {
    const key = group?.facetParameter
    if (!/^(?:[a-z]*country[a-z]*|locationHierarchy\d*)$/i.test(key) || !Array.isArray(group.values)) continue
    const ids = group.values.filter(v=>/^india$/i.test(v?.descriptor?.trim?.()) && v.count !== 0)
      .map(v=>v.id).filter(id=>typeof id==='string' && id.length>0 && id.length<=150)
    if (ids.length && ids.length<=100) return {[key]:[...new Set(ids)]}
  }
}

export function listing({source, board}, appliedFacets={}) {
  switch (source) {
    case 'greenhouse': return [greenhouse(board)+'?content=false']
    case 'ashby': return ['https://api.ashbyhq.com/posting-api/job-board/'+board]
    case 'lever': return ['https://api.lever.co/v0/postings/'+board+'?mode=json']
    case 'smartrecruiters': return [smart(board)+'?country=in&limit=100&offset=0']
    case 'oracle': return [oracle+'/recruitingCEJobRequisitions?onlyData=true&expand=requisitionList.otherWorkLocations&finder=findReqs;siteNumber=CX_45001,locationId=300000000106947,limit=100,offset=0,sortBy=POSTING_DATES_DESC']
    case 'amazon': return ['https://www.amazon.jobs/en/search.json?normalized_country_code%5B%5D=IND&category%5B%5D=software-development&sort=recent&result_limit=50&offset=0']
    case 'workday': return [workday(board)+'/jobs', { appliedFacets, limit:20, offset:0, searchText:'' }]
  }
}

export function detail({source, board, id}) {
  switch (source) {
    case 'greenhouse': return greenhouse(board)+'/'+id
    case 'smartrecruiters': return smart(board)+'/'+id
    case 'oracle': return oracle+'/recruitingCEJobRequisitionDetails/'+id+'?onlyData=true'
    case 'workday': return workday(board)+id
  }
}

export function rows(target, data, seen, baseline, observe) {
  const {source, board} = target
  const list = source === 'lever' ? data : source === 'workday' ? data?.jobPostings
    : source === 'oracle' ? data?.items?.[0]?.requisitionList
    : source === 'smartrecruiters' ? data?.content : data?.jobs
  if (!Array.isArray(list)) throw new Error('Missing job list')
  const out = []
  for (const job of list) {
    if (!job || typeof job !== 'object') continue
    const title = String(job.title ?? job.name ?? job.Title ?? job.text ?? '')
    let id, published, place
    switch (source) {
      case 'greenhouse':
        id = job.id; published = job.first_published; place = job.location?.name
        break
      case 'ashby':
        if (!job.isListed) continue
        id = job.jobUrl; published = job.publishedAt
        place = JSON.stringify([job.location, job.address, job.secondaryLocations])
        break
      case 'lever':
        id = job.id; published = job.createdAt; place = JSON.stringify(job.categories)
        break
      case 'smartrecruiters':
        if (job.location?.country?.toLowerCase() !== 'in' || job.company?.identifier?.toLowerCase() !== board.toLowerCase()) continue
        id = job.id; published = job.releasedDate
        break
      case 'oracle':
        if (job.PrimaryLocationCountry !== 'IN') continue
        id = job.Id; published = job.PostedDate
        break
      case 'amazon':
        if (job.country_code !== 'IND') continue
        id = job.id_icims; published = job.posted_date
        break
      case 'workday': {
        id = job.externalPath
        if (typeof id !== 'string' || !id.startsWith('/job/') || /[?#\\]|\.\./.test(id)) continue
        const days = /(\d+)\+? days ago/i.exec(job.postedOn)
        if (days && Number(days[1]) >= 7) continue
        place = job.locationsText
        break
      }
    }
    if (!id || String(id).length > 600 || !title.trim()) continue
    if (['greenhouse','smartrecruiters','oracle','amazon'].includes(source) && !/^\d+$/.test(String(id))) continue
    if (place && !india.test(place) && !/\bIN\b|remote|worldwide|APAC/i.test(place)) continue
    const t = typeof published === 'number' ? published / 1000 : Date.parse(published) / 1000
    if (Number.isFinite(t) && (t < seen - WEEK || t > seen + 86400)) continue
    const keep = engineering.test(title) || priority.test(title)
    if (observe && (keep || !place || india.test(place))) {
      observe({source,board,id:String(id),job,title,posted:Number.isFinite(t)?Math.floor(t):null,keep})
    }
    if (!keep) continue
    out.push({source, board, id:String(id), seen, baseline, rank:priority.test(title) ? 1 : 0, job})
  }
  return out
}

// Match the source-specific identities used in Rust, including Workday's
// fallback when a bullet is a generic label instead of a requisition ID.
export function evidence({source,board,id,job,title,posted}) {
  let external=id, company=board, url=''
  if (source==='workday') {
    const [tenant,dc,site]=board.split(':')
    const req=String(job.bulletFields?.[0] ?? '').trim()
    external=tenant+':'+(/\d/.test(req) && !/\s/.test(req) ? req : id)
    company=tenant
    url='https://'+tenant+'.'+dc+'.myworkdayjobs.com/'+site+id
  } else if (source==='greenhouse') {
    external=board+':'+id
    company=job.company_name || board
    url=job.absolute_url
  } else if (source==='lever') {
    external=board+':'+id
    url=job.hostedUrl
  } else if (source==='ashby') {
    external=board.toLowerCase()+':'+id.split(/[?#]/)[0].split('/').filter(Boolean).pop()
    url=id
  } else if (source==='smartrecruiters') {
    external=board.toLowerCase()+':'+id
    company=job.company?.name || board
    url=job.postingUrl
  } else if (source==='amazon') {
    company='Amazon'
    url='https://www.amazon.jobs'+job.job_path
  } else if (source==='oracle') {
    company='Oracle'
    url='https://careers.oracle.com/en/sites/jobsearch/job/'+id
  }
  return {source,external,company:String(company).slice(0,140),title:title.slice(0,220),
    url:typeof url==='string' && url.length<=1000 && url.startsWith('https://') ? url : '',posted}
}

// Never relay unexpected fields such as internal HR notes to the scoring service.
export function complete(row, data) {
  const {source, id} = row
  switch (source) {
    case 'oracle': {
      if (String(data.Id) !== id || data.PrimaryLocationCountry !== 'IN') return false
      const fields = ['Id','Title','PrimaryLocation','PrimaryLocationCountry','ExternalPostedStartDate',
        'ExternalPostedEndDate','ExternalDescriptionStr','ExternalQualificationsStr','ExternalResponsibilitiesStr','ShortDescriptionStr']
      row.job = Object.fromEntries(fields.map(k=>[k,data[k]]))
      break
    }
    case 'smartrecruiters':
      if (String(data.id) !== id || data.visibility !== 'PUBLIC' || !data.active) return false
      row.job = data
      break
    case 'workday':
      if (!data.jobPostingInfo?.jobDescription) throw new Error('Missing description')
      row.detail = data.jobPostingInfo
      break
    case 'greenhouse':
      if (String(data.id) !== id || !data.content) throw new Error('Missing description')
      row.job = {...row.job,...data, first_published:row.job.first_published || data.first_published}
      break
  }
  return true
}
