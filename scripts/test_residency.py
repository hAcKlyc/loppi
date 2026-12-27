import unittest
from verify_residency import BASE, compare, COST


def paired(count=3):
    return [dict(scope='app',host='M5',scenario='hidden',condition='AC cool',
                 warmup_s=300,duration_s=1800,complete=True,
                 build=dict(version='0.1.30' if (i+i//2)%2==0 else '0.1.31',
                            git_sha=BASE if (i+i//2)%2==0 else 'candidate',dirty=False),
                 per_hour={k:100 for k in COST}) for i in range(count*2)]


class TestResidency(unittest.TestCase):
    def test_unstable_or_partial_cannot_pass(self):
        for n in (3,5):
            data=paired(n)
            data[0]['per_hour']['cpu_s']=130
            self.assertEqual(compare(data)['verdict'],'unverified')
        for key,value in (('complete',False),('duration_s',1799),('condition','on battery'),('scope','core')):
            data=paired()
            data[0][key]=value
            self.assertEqual(compare(data)['verdict'],'unverified')

    def test_threshold_each_metric(self):
        self.assertEqual(compare(paired(2))['verdict'],'unverified')
        for name in COST:
            data=paired()
            for i in (1,2,5):
                data[i]['per_hour'][name]=110
            self.assertEqual(compare(data)['verdict'],'passed')
            for i in (1,2):
                data[i]['per_hour'][name]=111
            self.assertEqual(compare(data)['verdict'],'failed')
            data[0]['per_hour'][name]=115
            self.assertEqual(compare(data)['verdict'],'passed')
