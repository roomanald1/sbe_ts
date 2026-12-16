import pathlib,tempfile,unittest,json
from diagnose_orchestrator import choose_steps,deployment_changes,financial_packet,select_baseline,bounded,child
class Orchestrator(unittest.TestCase):
    def test_group(self):
        self.assertEqual(choose_steps({'results':[{'code':'AT_AUDIT_HEALTH','status':'FAIL'}]}),{'source':True,'errors':True,'financial':False})
    def test_pass(self):
        self.assertFalse(any(choose_steps({'results':[{'code':'AT_AUDIT_HEALTH','status':'PASS'}]}).values()))
    def test_identity(self):
        def report(image):return {'raw':{'after':{'a':{'id':f'id {image} 12 start 0'}}}}
        self.assertEqual(deployment_changes(report('x'),report('y'))[0]['status'],'IMAGE_CHANGED')
        self.assertEqual(deployment_changes(report('x'),report('x')),[])
    def test_financial(self):
        self.assertIn('NOT a reconciliation result',financial_packet({'results':[{'code':'financial_health','status':'BLOCKED','observed':'epoch missing'}]}))
    def test_baseline(self):
        with tempfile.TemporaryDirectory() as t:
            d=pathlib.Path(t); p=d/'sbe-diagnose-old';p.mkdir();(p/'report.json').write_text(json.dumps({'mode':'all','results':[],'raw':{'after':{'x':{}}}}));self.assertEqual(select_baseline(d,d/'other')[0],str(p/'report.json'));self.assertEqual(select_baseline(d,p),(None,None))
    def test_budget(self):
        with tempfile.TemporaryDirectory() as t:
            state,e=child(pathlib.Path(t),'skip',['does-not-exist'],0,20);self.assertEqual(state['status'],'SKIPPED_BUDGET');self.assertIsNone(e)
    def test_bounded(self):
        self.assertLessEqual(len(bounded('a\n'*10000,200)),200)
