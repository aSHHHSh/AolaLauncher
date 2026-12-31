// 桌面超分测试图。编译参数同 DesktopClock.as，改用 -swf FsrChart,960,560,50 FsrChart.as。
// 单独打开，约 8 秒后自动退出。图中的时间和 FPS 是静态排版样例。
package {
    import flash.display.Graphics;
    import flash.display.MovieClip;
    import flash.display.Sprite;
    import flash.events.Event;
    import flash.system.fscommand;
    import flash.text.TextField;
    import flash.text.TextFormat;
    import flash.utils.getTimer;

    public class FsrChart extends MovieClip {
        private var start:int;
        private function rect(x:Number, y:Number, w:Number, h:Number, rgb:uint, a:Number=1.0):void {
            graphics.beginFill(rgb,a);
            graphics.drawRect(x,y,w,h);
            graphics.endFill();
        }
        private function label(x:int,y:int,sz:int,rgb:uint,msg:String):void {
            var t:TextField=new TextField();
            t.defaultTextFormat=new TextFormat("Microsoft YaHei",sz,rgb);
            t.selectable=false;
            t.mouseEnabled=false;
            t.width=416; t.height=sz*2+6;
            t.x=x; t.y=y; t.text=msg;
            addChild(t);
        }
        public function FsrChart() {
            rect(0,0,960,560,0x8a8a8a);
            rect(1,1,958,558,0x182332);
            rect(4,4,16,16,0xff4050);
            rect(940,4,16,16,0x28d478);
            rect(4,540,16,16,0x3575ff);
            rect(940,540,16,16,0xffcf30);

            var colors:Array=[0x000000,0x202020,0x404040,0x808080,0xbfbfbf,0xffffff,
                0xf04048,0x28c478,0x3575ff,0x24cddd,0xe658bb,0xffce44];
            var i:int;
            for(i=0;i<12;i++) rect(24+76*i,14,76,38,colors[i]);

            for(i=0;i<2;i++) {
                var x:int=24+460*i;
                var ink:uint=i==0?0x192236:0xf5f8fc;
                rect(x,64,452,130,i==0?0xf5f8fc:0x101722);
                label(x+14,71,11,ink,"11 px   星启  任务  背包  好友  角色  战斗  设置   0123456789");
                label(x+14,94,14,ink,"14 px   像素边缘与小字  斜线  方格  时间  00:08.500");
                label(x+14,121,17,ink,"17 px   清晰度测试  1× / 1.5×   FPS  59.94");
                label(x+14,150,21,i==0?0x155ac6:0x42d5fd,"21 px   星启 • 星光与海洋    Aa Bb 64");
            }

            rect(24,206,452,170,0x232323);
            for(i=0;i<3;i++){
                var w:int=i+1;
                for(var u:int=0;u<132;u+=2*w) {
                    rect(36+146*i+u,218,w,68,0xeaeaea);
                }
                for(u=0;u<66;u+=2*w) {
                    rect(36+146*i,296+u,132,w,0xeaeaea);
                }
            }
            rect(484,206,452,170,0xe3e7ea);
            for(i=0;i<3;i++){
                var pitch:int=4<<i;
                for(u=0;u<=128;u+=pitch) {
                    rect(500+146*i+u,226,1,129,0x172637);
                    rect(500+146*i,226+u,129,1,0x172637);
                }
            }
            rect(24,388,452,158,0x101722);
            rect(484,388,226,158,0x202020);
            rect(710,388,226,158,0xe0e0e0);
            for(i=0;i<7;i++) {
                rect(500+30*i,393,30,20,0xffffff,(i+1)/8);
                rect(710+30*i,393,30,20,0x000000,(i+1)/8);
            }

            var overlay:Sprite=new Sprite();
            addChild(overlay);
            var g:Graphics=overlay.graphics;
            for(i=0;i<=12;i++) {
                g.lineStyle(i%3==0?1.5:0.75,0xffe298);
                g.moveTo(38,530);
                g.lineTo(450-15*i,527-10*i);
            }
            for(i=0;i<6;i++) {
                g.lineStyle(i%2==0?1:2,0x4ccaff);
                g.moveTo(40,409+i*8);
                g.curveTo(120,379+i*8,210,423+i*8);
            }
            g.lineStyle();
            g.beginFill(0xf94561,0.52); g.drawCircle(669,480,56); g.endFill();
            g.beginFill(0x00bfe7,0.60); g.drawCircle(751,480,56); g.endFill();
            for(i=0;i<6;i++) {
                g.lineStyle(0.8+0.16*i,0xffffff,0.70);
                g.drawCircle(550,480,8+8*i);
                g.lineStyle(0.8+0.16*i,0x000000,0.70);
                g.drawCircle(870,480,8+8*i);
            }
            start=getTimer();
            trace("FSR_CHART_READY "+start);
            addEventListener(Event.ENTER_FRAME,step);
        }

        private function step(e:Event):void {
            if(getTimer()-start>=8000) {
                removeEventListener(Event.ENTER_FRAME,step);
                trace("FSR_CHART_END "+(getTimer()-start));
                fscommand("quit");
            }
        }
    }
}
