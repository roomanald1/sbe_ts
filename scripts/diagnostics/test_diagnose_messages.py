import unittest,json
from diagnose_messages import parse,analyse,interval,SCHEMA,historical
class Messages(unittest.TestCase):
    def event(self,phase,ns=0,service='at',attempt='a',**kw):
        d=dict(schema=SCHEMA,message_id='m',attempt_id=attempt,boundary='audit',phase=phase,service=service,process_epoch='p',monotonic_ns=ns,**kw)
        return parse(json.dumps(d),service)
    def test_ack(self):
        d=analyse([self.event('send'),self.event('ack',5000000)])
        self.assertEqual(d['boundaries'][0]['timing'][0]['p95_ms'],5)
    def test_retry(self):
        d=analyse([self.event('send'),self.event('receive',1,attempt='b')]);self.assertFalse(d['pairs'])
    def test_duplicates(self):
        d=analyse([self.event('send'),self.event('send'),self.event('ack',5)]);self.assertFalse(d['pairs'])
    def test_clock(self):
        self.assertEqual(interval(self.event('send'),self.event('receive',2,service='insights'))['status'],'UNKNOWN_CLOCK')
    def test_shared_clock(self):
        a=self.event('send',wall_time_ns=100,clock_domain='c',clock_uncertainty_ns=10)
        b=self.event('receive',service='insights',wall_time_ns=1000100,clock_domain='c',clock_uncertainty_ns=20)
        self.assertEqual(interval(a,b)['ms'],1);self.assertEqual(interval(a,b)['uncertainty_ms'],.00003)
    def test_negative(self):
        self.assertEqual(interval(self.event('send',10),self.event('ack',1))['status'],'CLOCK_OR_ORDER_CONFLICT')
    def test_restart(self):
        a=self.event('send');b=self.event('ack');b['process_epoch']='different';self.assertEqual(interval(a,b)['status'],'UNKNOWN_CLOCK')
    def test_historical(self):self.assertEqual(historical({}),[])
    def test_parse(self):
        self.assertIsNone(parse('INFO unrelated','at'));self.assertEqual(parse('{"schema":"sbe.message.v1"}','at'),{'invalid':True});self.assertNotEqual(self.event('send')['message_id'],'m')
