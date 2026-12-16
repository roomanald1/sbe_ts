import unittest, hashlib
import diagnose_v13 as v
from diagnose_method_context import spans
class V13(unittest.TestCase):
    def fixture(self):
        s='fn receive() -> Result<(), (StatusCode, String)> {\n    return Err((StatusCode::CONFLICT, "Strategy or profile is no longer enabled".into()));\n}\n'
        return {'src/rust/auto_trader/src/routes.rs':(s.splitlines(),spans(s),hashlib.sha256(s.encode()).hexdigest())}
    def test_rejection(self):
        r=v.rejection_matches('status 409: Strategy or profile is no longer enabled','strategy',self.fixture());self.assertEqual(r[0]['function'],'receive');self.assertTrue(r[0]['status_match'])
    def test_same_service(self):
        self.assertEqual(v.rejection_matches('Strategy or profile is no longer enabled','auto-trader',self.fixture()),[])
    def test_unrelated(self):
        self.assertEqual(v.rejection_matches('something else failed','strategy',self.fixture()),[])
    def test_duration(self):
        f='src/rust/strategy/src/a.rs'; self.assertEqual(v.timeouts([{'file':f,'start':1,'end':1,'function':'f'}],{f:(['timeout(Duration::from_secs(2), x)'],[], '')})[0]['duration_ms'],2000)
    def test_gap(self):
        r=v.observed_intervals([{'id_type':'request_id','events':[{'service':'a','time':'2026-12-16T19:00:00Z'},{'service':'b','time':'2026-12-16T19:00:00.100Z'}]}]);self.assertAlmostEqual(r[0]['observed_gap_ms'],100)
    def test_missing_gap(self):
        self.assertEqual(v.observed_intervals([{'events':[{'time':None}]}]),[])
    def test_route(self):
        f='src/rust/strategy/src/a.rs'; n={'file':f,'crate':'strategy','function':'f','start':1,'end':1}; r={'file':'src/rust/auto_trader/src/a.rs','crate':'auto_trader','route':'/decision','handler_hint':'receive','line':8}; self.assertEqual(v.routes_for([n],[r],[],{f:(['send("/decision")'],[], '')})[0]['match'],'EXACT_ROUTE_LITERAL_CANDIDATE')
if __name__=='__main__':unittest.main()
