/* SPDX-License-Identifier: GPL-2.0-only */
/* Simulated grandmaster changes for our nqptp patches: returns the number of cases in which the
 * playback time computed by shairport-sync is wrong. Run by the Dockerfile inside the nqptp sources. */
#include "nqptp-message-handlers.c"
#include <stdio.h>
client_record clients[MAX_CLIENTS];
static int pokes; static uint64_t id,off,start; static int64_t chg;
void update_master_clock_info(int c,uint64_t i,const char*ip,uint64_t l,uint64_t o,uint64_t co,uint64_t m){(void)c;(void)ip;(void)l;id=i;off=o;chg=co;start=m;}
void send_awakening_announcement_sequence(const uint64_t a,const char*b,const int c,const uint8_t d,const uint8_t e){(void)a;(void)b;(void)c;(void)d;(void)e;pokes++;}
int get_client_id(char*n){(void)n;return 0;} const char*get_client_name(int c){(void)c;return "t";}
int find_clock_source_record(char*s,clock_source_private_data*c){(void)s;(void)c;return 0;} int create_clock_source_record(char*s,clock_source_private_data*c){(void)s;(void)c;return 0;}
static void p32(uint8_t*p,uint32_t v){p[0]=v>>24;p[1]=v>>16;p[2]=v>>8;p[3]=v;}
#define SENDER 0x1100000001ULL /* the clock identity in the packets of the sending device */
static clock_source_private_data*C=&clients[0].clocks_private[0]; static uint64_t now=1000000000000ULL;
static void ann(uint64_t g){struct ptp_announce_message m;memset(&m,0,sizeof m);p32(m.header.clockIdentity,0x11);p32(m.header.clockIdentity+4,1);p32(m.announce.grandmasterIdentity,g>>32);p32(m.announce.grandmasterIdentity+4,g);m.announce.grandmasterPriority1=248;handle_announce((char*)&m,sizeof m,C,now);}
static void send_fu(uint64_t from,uint64_t o){struct ptp_follow_up_message m;memset(&m,0,sizeof m);uint64_t t=now+o;p32(m.header.clockIdentity,from>>32);p32(m.header.clockIdentity+4,from);p32(m.follow_up.preciseOriginTimestamp+2,t/1000000000);p32(m.follow_up.preciseOriginTimestamp+6,t%1000000000);if(from==SENDER)handle_follow_up((char*)&m,sizeof m,C,0,now);else handle_grandmaster_follow_up((char*)&m,sizeof m,C,0,now);now+=125000000;}
static void fu(uint64_t o){send_fu(SENDER,o);}
/* what shairport-sync does with the published data */
static uint64_t aclk; static int64_t atime,alocal; static void sps(void){if(id!=aclk){atime-=chg;aclk=id;}alocal=atime-(int64_t)off;}
int main(void){
  const uint64_t A=0xAA,B=0xBB,OA=300000000000000ULL,OB=OA-112214540000000ULL; const char*N[]={"both together","identity first (0.5 s)","timeline first (0.5 s)","new master keeps old timeline","quick A-B-A, identity first","sender silent, B sends itself","sender silent, a stranger sends","100 changes, delayed samples","a device joins, delayed samples"};
  int bad=0;
  for(int s=0;s<9;s++){
    memset(clients,0,sizeof clients);clients[0].clock_is_active=1;C->flags=1<<clock_is_in_use;
    ann(A);for(int i=0;i<40;i++)fu(OA);aclk=A;atime=5000000000000LL+OA;sps();int64_t good=alocal,worst=0;
    #define FROM(f,o) do{send_fu(f,o);sps();int64_t e=llabs(alocal-good);if(e>worst)worst=e;}while(0)
    #define STEP(o) FROM(SENDER,o)
    if(s==0){ann(B);for(int i=0;i<80;i++)STEP(OB);}
    if(s==1){ann(B);for(int i=0;i<4;i++)STEP(OA);for(int i=0;i<76;i++)STEP(OB);}
    if(s==2){for(int i=0;i<4;i++)STEP(OB);ann(B);for(int i=0;i<76;i++)STEP(OB);}
    if(s==3){ann(B);for(int i=0;i<80;i++)STEP(OA);}
    if(s==4){ann(B);for(int i=0;i<4;i++)STEP(OA);for(int i=0;i<20;i++)STEP(OB);ann(A);for(int i=0;i<4;i++)STEP(OB);for(int i=0;i<60;i++)STEP(OA);}
    if(s==5){ann(B);for(int i=0;i<80;i++)FROM(B,OB);if(id!=B)bad++;}
    if(s==6){for(int i=0;i<80;i++)FROM(0xCC,OB);if(id!=A)bad++;}
    if(s==7){for(int n=1;n<=100;n++){int b=n&1;ann(b?B:A);for(int i=0;i<40;i++)STEP((b?OB:OA)-(i%8==5?0:(uint64_t)(1+(n*7+i*13)%60)*1000000));}}
    if(s==8){for(int n=0;n<5;n++){char t[]="x T 1.2.3.4";handle_control_port_messages(t,sizeof t,now);C->flags=1<<clock_is_in_use;ann(A);for(int i=0;i<40;i++)STEP(OA-(uint64_t)(i==0?500:(n*7+i*13)%60)*1000000);}if(worst>50000000)bad++;}
    double end=llabs(alocal-good)/1e6;printf("%-32s worst error %16.3f ms  at end %16.3f ms\n",N[s],worst/1e6,end);if(end>50)bad++;}
  printf("awakening sequences sent to working clocks: %d\n",pokes); if(pokes)bad++;
  return bad;}
