import json,sys
for line in sys.stdin:
 try:
  q=json.loads(line); m=q.get('method'); i=q.get('id')
  if m=='initialize': out={'protocolVersion':1,'agentCapabilities':{},'agentInfo':{'name':'fixture','version':'1'}}
  elif m=='session/new': out={'sessionId':'fixture-session'}
  elif m=='session/prompt': out={'stopReason':'end_turn'}
  else: continue
  print(json.dumps({'jsonrpc':'2.0','id':i,'result':out}),flush=True)
 except Exception: pass
