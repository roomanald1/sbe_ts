import unittest, tempfile, pathlib, json
import diagnose_v12 as d
class V12(unittest.TestCase):
    def test_plain(self):
        x=d.parse('2026-12-16T19:00:00Z ERROR audit failed order_id=abc1234')
        self.assertEqual(x['level'],'ERROR');self.assertIn('order_id',x['ids']);self.assertEqual(x['time'],'2026-12-16T19:00:00Z')
    def test_actual_style(self):
        x=d.parse('2026-12-16T19:00:00Z Insights audit maintenance failed: database is locked')
        self.assertIn('Insights audit maintenance failed',x['message']);self.assertEqual(x['severity_basis'],'text heuristic')
    def test_structured(self):
        x=d.parse(json.dumps({'level':'WARN','fields':{'message':'audit delayed','decision_id':'abc123'},'filename':'src/lib.rs','line_number':22}))
        self.assertEqual(x['location']['line'],22);self.assertIn('decision_id',x['ids'])
    def test_info(self):self.assertIsNone(d.parse('{"level":"INFO","fields":{"message":"error recovery succeeded"}}'))
    def test_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            p=pathlib.Path(tmp)/'src/rust/insights/src/lib.rs';p.parent.mkdir(parents=True);p.write_text('fn worker() {\n eprintln!("Insights audit maintenance failed: {error}");\n let url = "http://auto-trader:8080/status";\n router.route("/status", get(status));\n}\n')
            sites,routes,links,cov=d.index(pathlib.Path(tmp));m=d.attribute(d.parse('Insights audit maintenance failed: locked'),'sbe-system-insights-1',sites)
            self.assertEqual(m[0]['line'],2);self.assertEqual(m[0]['function'],'worker');self.assertEqual(routes[0]['handler_hint'],'status');self.assertEqual(links[0]['destination_hint'],'auto_trader')
    def test_group(self):
        e=d.parse('ERROR timeout decision_id=123456');samples=[{'service':'insights','events':[e,e]},{'service':'auto-trader','events':[e]}];g,c=d.groups(samples,[]);self.assertEqual(g[0]['count'],2);self.assertEqual(len(c),1)
    def test_secret(self):self.assertNotIn('abc123',d.redact('password=abc123'))
    def test_normalize(self):self.assertEqual(d.normalize('failed 123456'),d.normalize('failed 234567'))
    def test_unknown(self):self.assertIn('UNKNOWN',d.brief({'coverage':[],'groups':[],'correlations':[],'routes':[],'links':[],'log_requested':True,'log_containers_collected':0}))
