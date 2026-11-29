"""The agent-benchmark clip: a 24 s synthetic app recording with known ground truth.

Footer and table text is small, the balance changes at 10.0 s, a toast shows only
from 17.0 to 18.5 s, and whisper.cpp's jfk.wav starts at 2 s. score() in
benchmark-claude.py checks answers against exactly these values.
"""
import argparse,pathlib,subprocess
from PIL import Image,ImageDraw,ImageFont
p=argparse.ArgumentParser();p.add_argument('--ffmpeg',default='ffmpeg');p.add_argument('--speech',default='.local/fixtures/jfk.wav');p.add_argument('--output',default='.local/benchmark/clip.mp4');a=p.parse_args()
ffmpeg,jfk,out=a.ffmpeg,a.speech,a.output;pathlib.Path(out).parent.mkdir(parents=True,exist_ok=True)
fonts=[('/System/Library/Fonts/Supplemental/Arial.ttf','/System/Library/Fonts/Supplemental/Arial Bold.ttf'),('C:/Windows/Fonts/arial.ttf','C:/Windows/Fonts/arialbd.ttf')]
F,B=next((f for f in fonts if pathlib.Path(f[0]).exists() and pathlib.Path(f[1]).exists()),(None,None))
if not F:raise SystemExit('Arial and Arial Bold not found')
f=lambda s,b=False:ImageFont.truetype(B if b else F,s)
W,H,FPS,SEC=1280,720,30,24
EMAIL='maya.chen@example.com'
def frame(n):
 t=n/FPS;im=Image.new('RGB',(W,H),'#f4f5f7');d=ImageDraw.Draw(im)
 d.rectangle((0,0,W,64),fill='#1f2a44');d.text((24,16),'Ledgerly',font=f(28,True),fill='white')
 d.text((24,H-26),'Build 4.12.7-rc3 · region eu-west-2',font=f(13),fill='#8a8f99')
 if t<6:
  d.text((520,150),'Sign in',font=f(44,True),fill='#1f2a44')
  d.rounded_rectangle((440,240,840,290),8,outline='#aab',fill='white')
  typed=EMAIL[:max(0,min(len(EMAIL),int((t-0.5)/3.5*len(EMAIL))))]
  d.text((456,253),typed,font=f(22),fill='#222')
  d.rounded_rectangle((440,310,840,360),8,outline='#aab',fill='white');d.text((456,323),'•'*(8 if t>4.5 else 0),font=f(22),fill='#222')
  d.rounded_rectangle((440,390,840,440),8,fill='#3a6ff7');d.text((610,402),'Continue',font=f(22,True),fill='white')
 elif t<14:
  d.text((60,100),'Dashboard',font=f(40,True),fill='#1f2a44')
  d.text((60,180),'Balance',font=f(24),fill='#555')
  d.text((60,215),'$1,248.30' if t<10 else '$1,249.80',font=f(64,True),fill='#111')
  rows=[('Invoice #A-7731','$312.00'),('Refund #R-0192','-$45.50'),('Payout #P-5508','$1,020.00')]
  for i,(a,b) in enumerate(rows):
   y=360+i*34;d.text((60,y),a,font=f(16),fill='#333');d.text((360,y),b,font=f(16),fill='#333')
 else:
  d.text((60,100),'Settings',font=f(40,True),fill='#1f2a44')
  for i,(a,b) in enumerate([('Two-factor authentication','ON'),('Email receipts','OFF'),('Currency','USD')]):
   y=190+i*60;d.text((60,y),a,font=f(24),fill='#333');d.text((520,y),b,font=f(24,True),fill='#1a7f37' if b=='ON' else '#333')
  if 17.0<=t<18.5:
   d.rounded_rectangle((900,600,1250,660),10,fill='#c62828');d.text((920,617),'Sync failed: E-4012',font=f(22,True),fill='white')
 return im
p=subprocess.Popen([ffmpeg,'-v','error','-y','-f','rawvideo','-pixel_format','rgb24','-video_size',f'{W}x{H}','-framerate',str(FPS),'-i','-','-i',jfk,'-filter_complex','[1:a]adelay=2000|2000,apad,atrim=0:24[a]','-map','0:v','-map','[a]','-c:v','libx264','-crf','16','-pix_fmt','yuv420p','-c:a','aac','-b:a','96k','-shortest',out],stdin=subprocess.PIPE)
for n in range(FPS*SEC):p.stdin.write(frame(n).tobytes())
p.stdin.close();assert p.wait()==0
