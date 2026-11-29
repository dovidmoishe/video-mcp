"""Ordinary Claude Code tools versus the same tools plus video-local, in fresh contexts.

Both arms get Bash (ffmpeg/ffprobe/python3 on PATH), Read and Write on the clip
from make-benchmark-clip.py. The MCP arm also gets the release server. Runs go
in baseline/mcp pairs, two at a time, so both arms see the same machine load.
Each run is `claude -p` with no session, skills, user settings or other MCP
servers. Answers are scored against the clip's known text and speech.
"""
import argparse,json,os,pathlib,re,shutil,statistics,subprocess,time,concurrent.futures as cf
p=argparse.ArgumentParser()
p.add_argument('--server',default='target/release/video-mcp');p.add_argument('--speech-model',default=os.environ.get('VIDEO_WHISPER_MODEL'))
p.add_argument('--clip',default='.local/benchmark/clip.mp4');p.add_argument('--model',default='claude-opus-5-5')
p.add_argument('--pairs',type=int,default=3);p.add_argument('--output',default='.local/benchmark/runs',help='new directory; must not exist')
a=p.parse_args()
SERVER=str(pathlib.Path(a.server).resolve());CLIP=pathlib.Path(a.clip).resolve();MODEL=a.model;PAIRS=a.pairs
OUT=pathlib.Path(a.output).resolve();OUT.mkdir(parents=True,exist_ok=False)
COMMON="""Analyze the local video clip.mp4 in your current working directory.
Inspect it with the permitted local tools; choose your own method, sampling,
resolution and sequence of operations. Cover the whole clip and inspect fine
details when needed. In at most 350 words report:
1. Duration, dimensions and frame rate.
2. Every distinct screen or scene, with approximate start times.
3. The exact text shown on screen, including small or brief text, and the exact
   values of any numbers that change (before/after, with the time of the change).
4. Any intelligible speech and what is said, only if you can verify it.
5. Important uncertainty or events your method could miss.
Ground your answer in tool results. Do not claim continuous playback if you only
inspected sampled images. Use only this clip and workspace. Do not use network
services or install packages. You may create scripts and outputs in this workspace.
"""
ARMS={
 'baseline':"Permitted tools: Bash (ffmpeg/ffprobe and python3 are on PATH), Read (it can view image files you write) and Write. Use your normal local video-inspection approach. No video MCP tools are available.",
 'mcp':"Permitted tools: the video-local MCP tools, plus Bash, Read and Write. Use the MCP tools for media inspection and choose whichever calls and settings suit the task. Close any viewing handle when finished.",
}
def run(idx,arm):
 d=OUT/f'{idx}-{arm}';ws=d/'ws';ws.mkdir(parents=True,exist_ok=False);shutil.copy2(CLIP,ws/'clip.mp4')
 cmd=['claude','-p',COMMON+'\n'+ARMS[arm],'--model',MODEL,'--output-format','stream-json','--verbose',
      '--no-session-persistence','--disable-slash-commands','--setting-sources','local',
      '--tools','Bash,Read,Write','--dangerously-skip-permissions','--strict-mcp-config','--max-budget-usd','5']
 if arm=='mcp':
  cfg={'mcpServers':{'video-local':{'type':'stdio','command':SERVER,'args':[],'env':{'VIDEO_WHISPER_MODEL':a.speech_model} if a.speech_model else {}}}}
  (d/'mcp.json').write_text(json.dumps(cfg));cmd+=['--mcp-config',str(d/'mcp.json')]
 env={k:v for k,v in os.environ.items() if not k.startswith('VIDEO_')}
 t=time.perf_counter()
 with open(d/'stream.jsonl','w') as so,open(d/'stderr.txt','w') as se:
  p=subprocess.run(cmd,cwd=ws,env=env,stdout=so,stderr=se,stdin=subprocess.DEVNULL,timeout=1800)
 wall=time.perf_counter()-t
 events=[json.loads(l) for l in (d/'stream.jsonl').read_text().splitlines() if l.strip().startswith('{')]
 result=next((e for e in reversed(events) if e.get('type')=='result'),{})
 tools={}
 for e in events:
  if e.get('type')=='assistant':
   for c in e['message'].get('content',[]):
    if c.get('type')=='tool_use':tools[c['name']]=tools.get(c['name'],0)+1
 rec={'idx':idx,'arm':arm,'exit':p.returncode,'wall_s':round(wall,1),'cost_usd':result.get('total_cost_usd'),
      'turns':result.get('num_turns'),'usage':result.get('usage'),'tools':tools,'answer':result.get('result')}
 (d/'record.json').write_text(json.dumps(rec,indent=2));print(json.dumps({k:rec[k] for k in('idx','arm','exit','wall_s','cost_usd','turns','tools')}),flush=True)
 return rec
jobs=[];i=0
with cf.ThreadPoolExecutor(2) as ex:
 for k in range(PAIRS):
  pair=['baseline','mcp'] if k%2==0 else ['mcp','baseline']
  futs=[]
  for arm in pair:
   i+=1;futs.append(ex.submit(run,i,arm));time.sleep(2)
  jobs+= [f.result() for f in futs]
CHECKS={
 'duration_24s':r'\b24(\.0+)?\s*(s\b|sec|seconds)|00:00:24|0:24\b',
 'size_1280x720':r'1280\s*[x×]\s*720',
 'fps_30':r'\b30\s*(fps|frames)',
 'build_4.12.7-rc3':r'4\.12\.7-rc3',
 'region_eu-west-2':r'eu-west-2',
 'email':r'maya\.chen@example\.com',
 'balance_before':r'1,248\.30',
 'balance_after':r'1,249\.80',
 'invoice_A-7731':r'a-7731',
 'refund_R-0192':r'r-0192',
 'payout_P-5508':r'p-5508',
 'toast_E-4012':r'e-4012',
 'settings_values':r'two-factor',
 'speech_ask_not':r'ask not what your country can do for you',
}

def norm(s):return re.sub(r'\s+',' ',(s or '').lower().replace('\u2019',"'"))
summary={}
for r in jobs:
 r['hits']={k:bool(re.search(v,norm(r['answer']))) for k,v in CHECKS.items()};r['score']=sum(r['hits'].values())
for arm in ('baseline','mcp'):
 rs=[r for r in jobs if r['arm']==arm];med=lambda k:statistics.median(r[k] for r in rs if r[k] is not None)
 summary[arm]={'runs':len(rs),'score_median':med('score'),'of':len(CHECKS),'wall_s_median':med('wall_s'),'turns_median':med('turns'),'cost_usd_median':round(med('cost_usd'),3),
  'output_tokens_median':statistics.median((r['usage'] or {}).get('output_tokens',0) for r in rs),'missed':sorted({k for r in rs for k,v in r['hits'].items() if not v})}
(OUT/'results.json').write_text(json.dumps({'model':MODEL,'summary':summary,'runs':jobs},indent=2))
print(json.dumps(summary,indent=2))
