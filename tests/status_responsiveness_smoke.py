#!/usr/bin/env python3
"""Stress the actual status API using large synthetic cache and site trees."""
import concurrent.futures, http.client, json, os, pathlib, socket, subprocess, sys, tempfile, time
binary=str(pathlib.Path(sys.argv[1]).resolve())
def request(port,path='/_api/status',method='GET',body=None):
    c=http.client.HTTPConnection('127.0.0.1',port,timeout=30); start=time.monotonic()
    c.request(method,path,body,{'Connection':'close','Content-Type':'application/json'}); r=c.getresponse(); raw=r.read(); c.close()
    return r.status,json.loads(raw),time.monotonic()-start
def wait_details(port):
    end=time.monotonic()+30
    while time.monotonic()<end:
        code,doc,_=request(port)
        assert code==200 and doc['ok']
        if not doc['status_details_pending'] and all(doc['status_details_ready'].values()): return doc
        time.sleep(.05)
    raise AssertionError('background summaries did not complete')
with tempfile.TemporaryDirectory(prefix='retroweb-status-scale-') as tmp:
    root=pathlib.Path(tmp);data=root/'data';cache=data/'cache/wayback/1998/status.example';cache.mkdir(parents=True);local=data/'sites/status-local.example';local.mkdir(parents=True)
    for i in range(12000): (cache/f'{i}.body').write_bytes(b'X')
    for i in range(3000): (local/f'{i}.html').write_bytes(b'abc')
    with socket.socket() as s:s.bind(('127.0.0.1',0));port=s.getsockname()[1]
    cfg=root/'config.toml';cfg.write_text(f'listen="127.0.0.1:{port}"\ndata_dir="{data}"\nmail_enabled=false\nbrowservice_enabled=false\nrss_feeds=[]\n')
    log=(root/'log').open('w+');proc=subprocess.Popen(['/bin/sh',binary,'run','-c',str(cfg)],cwd=root,stdout=log,stderr=subprocess.STDOUT,env=dict(os.environ,NO_COLOR='1'))
    try:
        for _ in range(300):
            if proc.poll() is not None: raise RuntimeError((root/'log').read_text())
            try: code,first,elapsed=request(port);break
            except OSError: time.sleep(.05)
        else: raise AssertionError('startup timeout')
        assert code==200 and first['ok'] and first['settings'] and 'status_details_ready' in first and 'status_details_pending' in first
        assert elapsed<2.0,('slow first status response',elapsed)
        for key in ('cache','local_sites','serial_ports','mail_accounts','dynamic_sites','docker_sites'):
            if not first['status_details_ready'][key]: assert first[key] is None,(key,first[key])
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            samples=list(pool.map(lambda _:request(port),range(16)))
        assert all(code==200 and doc['settings'] for code,doc,_ in samples)
        assert max(x[2] for x in samples)<2.0,('slow simultaneous status response',samples)
        done=wait_details(port)
        assert done['cache']['total_files']==12000 and done['cache']['total_bytes']==12000,done['cache']
        loc=next(x for x in done['local_sites'] if x['domain']=='status-local.example');assert loc['file_count']==3000 and loc['total_bytes']==9000,loc
        assert isinstance(done['serial_ports'],list) and isinstance(done['docker_sites'],list) and isinstance(done['mail_accounts'],list)
        # A forced refresh is nonblocking and returns a consistent previous value
        # until its replacement is ready; no real user data is touched.
        (cache/'extra.body').write_bytes(b'XX'); (local/'extra.html').write_bytes(b'xyz')
        code,partial,refresh_elapsed=request(port,'/_api/status?refresh=1')
        assert code==200 and partial['status_details_pending'] and refresh_elapsed<2.0
        assert partial['status_details_ready']['cache'] and partial['cache']['total_files'] in (12000,12001)
        done=wait_details(port)
        assert done['cache']['total_files']==12001 and done['cache']['total_bytes']==12002
        loc=next(x for x in done['local_sites'] if x['domain']=='status-local.example');assert loc['file_count']==3001 and loc['total_bytes']==9003
        # Settings remain immediately available and savable while details scan.
        code,pending,_=request(port,'/_api/status?refresh=1'); st=pending['settings']; st['weather_city']='Status Test City'
        code,result,_=request(port,'/_api/settings','POST',json.dumps(st).encode());assert code==200 and result['ok']
        assert request(port)[1]['settings']['weather_city']=='Status Test City'
        done=wait_details(port)
        print('PASS: 12k cached pages, 3k site files; initial %.0f ms, concurrent max %.0f ms; background exact counts, refresh and settings save' % (elapsed*1000,max(x[2] for x in samples)*1000))
    finally:
        proc.terminate()
        try:proc.wait(timeout=5)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        log.close()
